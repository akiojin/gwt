---
id: managed-hooks-v2
title: gwt Managed-Hooks v2（Execution Control / Evidence / Gate 契約）
area: skills
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3248
supersedes_issues:
  - 3248
---

# gwt Managed-Hooks v2（Execution Control / Evidence / Gate 契約）

> 転記注記: 原典は Issue #3248 のコメント格納型 SPEC（最新版は 2026-11-25 再投稿の 5 分割コメント、コメント [43]〜[47]。旧版は 2026-09-22 の 4 分割コメント [38]〜[41]）。原典の FR-001〜FR-268（うち FR-194〜FR-215 は原典が archived continuation index として定義を再掲しない範囲指定、FR-216〜FR-228 は #2359 の mirror 範囲指定）と FR-4237-001〜FR-4237-004 を転記した。受け入れシナリオは本文シナリオ 1〜7 を AC-001〜AC-007 へ、Addendum 群の AS 群を AC-008〜AC-031 へ、成功基準を AC-032〜AC-038 へ対応付けた（対応表は specs/MIGRATION.md）。**状態注記**: 2026-08-07 Current Baseline（normative）が下位本文に優先する。本 SPEC は現在 lane／Intake の SPEC ではなく、linked-owner Execution の control／evidence／gate 契約を所有する。初期 FR-001〜FR-011、Intake／lane／`SessionKind`／lane file／reduced skill set を前提とする要件、および Intake artifact gate の lane 固有部分は #3245（PR #3429）により superseded であり再実装しない。2026-09-21 の PM 裁定で本 SPEC は close され、残件は子 Issue #4541〜#4546 に分割された（lane-first の T-001〜T-097 は PR #3429 で削除済みの死んだ scope、T-329〜T-334 は着地済み）。broad な `SPEC #3248` launch は禁止であり、実行は current task cluster と direct owner を明記して行う。 **原典の受け入れシナリオの収録（v1 r2）**: AC-008〜AC-031 に当たる原典の項目 198 件を、受け入れ基準の節の末尾「原典の受け入れシナリオ（原典の節と番号を保持）」に原典の文面のまま収録した。次の 11 件は収録していない: AS-233・AS-234（2026-08-04 Addendum: Completed-generation PR Handoff Liveness。AC-030 が示す範囲 AS-191〜AS-232 の外）、シナリオ 235〜238（2026-08-15 Addendum: Terminal Blocked Build Abort Liveness）とシナリオ 239〜243（2026-08-19 Amendment: Draft-First Automated Review Gate (Issue #3686)）（どちらの節も、対応する集約の行が AC-008〜AC-031 に無い）。Issue #4237 の節の 4 項目（AC-4237-1〜4）は、原典では未チェックのチェック欄つきで、チェック欄は写していない。 **要件の文面の差し替え（v2 r1）**: 機能要件のうち原典に同じ ID の定義行がある行を原典の定義と突き合わせ、要約・切り詰めになっていた 159 行を原典の定義の全文（折り返しは 1 行につないだ）へ差し替えた。行末の superseded・読み替えの注記は仕様が足した注記で、原典の全文の後ろに残した。原典に定義行があり仕様に無かった 41 件（Issue 別の節の AC-4368-N・AC-4453-N・AC-5064-N・AC-5197-N・AC-7494-N、および SC-211〜SC-243 の定義 23 件）を原典の ID のまま足した。チェック欄は写していない（足した AC のうち原典でチェック済みは AC-4453-1・AC-4453-2・AC-4453-3、ほかはチェック欄なしまたは未チェック）。AC-001〜AC-007・AC-032〜AC-038・NF-001〜NF-003 は転記時の付番で原典に同じ ID の定義が無く、この版では変えていない。

## 目的と対象範囲

managed-hooks システムの v2 として、linked owner に束縛された Execution Control、trusted verification/evidence、prompt-to-action obligation、completion/PR/transport の fail-closed gate、およびそれらの共通 policy 契約を所有する（現行 scope）。歴史的には lane-first re-architecture（LaneProfile registry、HookContext、provider-agnostic materialize）として起票されたが、lane 機構は #3245 で廃止され、本 SPEC の正本は Execution control／evidence／gate 契約に再編された。

対象範囲:

- Execution Control Record と repo-scoped Trusted Evidence Store
- Verification Run Record／User Verification Record と completion／PR gate
- Owner Artifact Snapshot／Revision と freshness gate、Artifact Write Transaction
- PR Lifecycle Evidence と Merge-Readiness Gate
- Authorized Transport Intent と mutation sink の分類・保護
- Gate Decision Record と Gate Doctor（recovery action plan）
- Action Obligation／User Directive と settlement
- Permission Mode Decision（Forced Skip Permission の launch readiness）
- Intake Inspection（履歴 scope を含む）と artifact lint

## 対象外

- lane／Intake 機構そのもの（#3245 で廃止。新規 lane の具体 profile 策定も対象外）
- managed-hook の配布・health／doctor substrate（#1935 が owner）
- governance liveness と effect/cause／protected transport の実装（#3393 P6 が owner。本 SPEC は契約を所有）
- Work／Session projection と Host recovery（#2359 が owner）
- launch entrypoint（#3165／#1921／#3431 が owner）
- Board／Work のデータモデル変更（#2359）、coordination guidance の文言そのもの（#1974 が owner）
- agent 検出・起動ウィザード（#1921／#2014）

## 用語

- **Execution Control Record**: linked SPEC／plain Issue session の実行制御レコード。owner kind/number、primary session id、entrypoint、bundled-required scope、owner artifact snapshots、状態（stale／conflict 等）を保持する
- **Trusted Evidence Store**: repo-scoped な信頼証拠ストア。control-plane operations または runner 経由でのみ書かれ、tamper-evident な hash chain を持つ
- **Verification Run Record**: `gwt-verify` や E2E runner が発行する tool-generated な検証記録。session／owner／worktree／HEAD・diff fingerprint に束縛される
- **User Verification Record**: `confirmed`／`skipped`／`n/a` を表す信頼記録。agent の prose や PR body からは受理されない
- **Gate Decision Record**: 各 gate の block／deny／stale／conflict 等の判断記録。recovery actions を含む
- **Authorized Transport Intent**: control plane が発行する単回使用の mutation 許可。operation kind、owner、expected HEAD/base/revision、writer session、expiry、nonce を束縛する
- **Action Obligation Record**: user prompt や commitment から生じる型付き義務と、その settlement 状態
- **LaneProfile**（履歴用語）: lane ごとの差別化の束 `{ id, guidance_variant, skill_set, policy_flags }`。lane 機構は #3245 で廃止済み

## 振る舞い

- producing-work の completion／PR handoff は、tool-generated で新鮮な証拠（Verification Run Record、Coverage Map、User Verification Record）が揃った場合だけ受理され、手書き・stale・別 session／別 owner／別 HEAD の証拠は拒否される
- owner artifact が active Execution の背後で更新されると、対象の Execution Control Record は stale になり、refresh/adopt するまで mutating tools は deny される（Runtime Stale Interruption）
- GitHub／SCM への mutation は Authorized Transport Intent を持つ canonical wrapper 経由でのみ行われ、汎用 Bash からの直接 mutation は gate を満たさない
- すべての gate 拒否は Gate Decision Record として残り、Gate Doctor が Recovery Action Plan を提示する
- launch は Permission Mode Decision を記録し、Forced Skip Permission を表現できない provider の launch は fail-closed で拒否される

## 機能要件

### 本文: lane-first re-architecture（FR-001〜FR-011、Baseline により superseded）

- FR-001: lane を宣言的 registry（LaneProfile の集合）として定義し、`intake`／`execution` を初期 profile、既定を `execution` とする。lane 追加は profile 追加のみで可能でなければならない（superseded: lane 機構は #3245 で廃止）
- FR-002: LaneProfile は `guidance_variant` / `skill_set` / `policy_flags` を宣言し、guidance・skill 配布・hook 挙動の差別化はすべて profile 参照で行う（hook ごとの ad-hoc `from_env()` 分岐を廃する）。（superseded）
- FR-003: launch は解決した lane を worktree の lane file（source of truth）に materialize しなければならない。`GWT_SESSION_KIND` env は fast-path として併存してよいが、hook は lane file を最終真実として決定的に読む。（superseded）
- FR-004: hook 実行は単一の HookContext（session／lane profile／workspace projection／board scope）を 1 回だけ解決し全 handler に注入しなければならない。handler 個別の重複ロードを廃する
- FR-005: 4 つの skill-*-stop-check を単一の汎用 StateFileStopCheck に統合し、fail-open／session 一致／stop_hook_active を共通ロジックで一貫させる
- FR-006: PreToolUse policy（workflow_policy の gate 群 + block_bash_policy の sub-blocker 群）を HookContext 上の順序付き lane-aware gate pipeline として再構成する。
- FR-007: board_reminder を state／decision／render に分割し、Work-state reminder の出し分けを LaneProfile.policy_flags で制御する（lane 固有部分は superseded）
- FR-008: managed hooks の materialize を provider-agnostic な単一 generator に統合し、binary-path 解決／marker マージ／shell 形式／credential bridge を共通化する。各 provider は transport shape 宣言のみを持つ
- FR-009: 既存不変を維持しなければならない — stop_hook_active fail-safe、parse/IO エラー fail-open、user hook 100% 保存、既存 provider surface のみ更新、Stop envelope 制約、multi-agent transport（GWT_SESSION_ID）、lane file 欠落 → execution 既定の後方互換
- FR-010: 移行は strangler-fig（big-bang 禁止）で行い、各 phase で数百の既存 hook テストを GREEN に保ち、各 phase が単独配信可能でなければならない。
- FR-011: ユーザー要望の差別化 4 面（intake 限定の reduced skill set / production code 編集ブロック / 完了 Stop-check / lane 別 SessionStart 导线）を LaneProfile.policy_flags として実装する。（superseded）

### Intake Artifact Gate Hardening（FR-012〜FR-019、lane 固有部分は superseded）

- FR-012: `intake.outcome.record` JSON operation を追加し、current session の intake outcome を worktree-local state に保存しなければならない。outcome は `issue_created` / `issue_updated` / `spec_created` / `spec_updated` / `no_action` を表し、Issue/SPEC outcome は number、`no_action` は非空 reason を必須とする。
- FR-013: `issue.create`, `issue.comment`, `issue.spec.create`, `issue.spec.edit` の成功時、resolved lane が intake かつ `GWT_SESSION_ID` がある場合は、該当 outcome を自動記録しなければならない。Board 投稿は outcome として扱ってはならない。
- FR-014: Stop chain に intake completion hard gate を追加し、LaneProfile の `completion_gate` が true の lane で current session の valid outcome が無い場合は StopBlock しなければならない。`stop_hook_active` と parse/IO error fail-open の既存 Stop 契約は維持する。
- FR-015: Execution lane、旧 worktree、lane file 欠落時の挙動は不変とし、intake outcome gate は発火してはならない
- FR-016: Intake lane must mark an artifact requirement as dirty on each `UserPromptSubmit` by storing `required_since` for the current session. Stop may pass only when a valid outcome has `recorded_at >= required_since`.（FR-168 により typed obligations へ supersede 予定）
- FR-017: Board entries and natural-language answers must never satisfy the intake artifact gate. Only Issue/SPEC operations or explicit `intake.outcome.record` may clear the dirty marker.
- FR-018: Lane policy must split self-improvement into capture and stop handling: `self_improvement_capture` can run in intake to create/update candidates, while `self_improvement_stop` remains producing-work handling of pending candidates.（#3164 関連。2026-09-05 の #3164 Retirement と #3245 の lane 廃止により、LaneProfile `policy_flags` からの `self_improvement_stop`／`self_improvement_capture` 除去が関連裁定）
- FR-019: #3248 P7 completion must include the #3164 workflow auto-capture helper contract in its required implementation scope. A PR that implements only intake outcome state and StopBlock without auto-capture is incomplete.

### Multi-Issue Primary Owner Bundle（FR-020〜FR-027）

- FR-020: Intake artifact updates for multi-Issue work must classify every related owner as bundled-required, dependent-follow-up, or reference-only
- FR-021: Bundled-required scope must be represented in the Primary Execution Owner's tasks and completion criteria, not only in the related Issue/SPEC
- FR-022: Execution guidance / build completion must treat bundled-required scope as part of the Primary owner. A single-Issue launch must have enough primary-context to implement the full bundled scope.
- FR-023: Dependent follow-up owners must be recorded with explicit ordering and must not block Primary completion unless marked bundled-required
- FR-024: Execution guidance and completion gates must require one Single Primary Execution Agent/Session for the Primary Execution Owner's bundled-required scope. Independent multi-agent splits may not satisfy bundled-required completion unless the work is explicitly reclassified as dependent-follow-up with ordering.
- FR-025: Completion gates must require a Verification Evidence Bundle for both Primary and bundled-required scope, including added/updated tests and the exact verification commands/results.
- FR-026: E2E or managed-hook lifecycle coverage is required when the change affects workflow hooks, GUI/session lifecycle, StopBlock behavior, or user-visible coordination flow. #3248 P7 specifically requires lifecycle coverage for intake outcome, StopBlock, and self-improvement capture.
- FR-027: Helper subagents may be used only as subordinate contributors. The primary Execution agent/session remains responsible for integration, final test execution, evidence recording, and done/PR handoff

### Build Completion Evidence Gate（FR-028〜FR-032）

- FR-028: `build.complete` for `gwt-build-spec` must require a structured Build Completion Evidence Manifest and validate it before deactivating the build state
- FR-029: `build.complete` must validate that the current `GWT_SESSION_ID` matches the active build state's `session_id`; owner spec match alone is insufficient.
- FR-030: The manifest must include Primary Execution Owner, bundled-required owner coverage, files or behavior surfaces changed, tests added/updated, verification commands with results, E2E/managed-hook lifecycle result when required, and User Verification Result status
- FR-031: If required E2E/managed-hook coverage cannot run, the agent must use a blocked build exit with blocker reason and missing verification. It must not call `build.complete`
- FR-032: PR create/update gates must consume the stored build completion evidence and refuse handoff when the manifest is missing, stale, from another session, or lacks required E2E／User Verification evidence

### Execution Control Plane Coverage and Provenance（FR-033〜FR-040）

- FR-033: Execution launch must create or refresh an Execution Control Record for both linked SPEC and linked plain Issue sessions. It must record owner kind/number, primary session id, entrypoint, and bundled-required scope.
- FR-034: `gwt-fix-issue` must be covered by the same lifecycle / StopBlock / completion evidence gate as `gwt-build-spec`, either by a generic `execution.*` lifecycle or by a fix-issue-specific state that feeds the shared gate.
- FR-035: Verification evidence accepted by completion gates must be tool-generated. `gwt-verify` and E2E/managed-hook lifecycle runners must emit Verification Run Records bound to session id, owner, worktree, HEAD/diff fingerprint, changed-surface classification, command exits, artifacts, and User Verification Result
- FR-036: Completion gates must reject evidence that is handwritten-only, stale, from another session, for another owner, for another HEAD/diff fingerprint, missing bundled-required coverage, or missing required E2E/User Verification result. A non-zero test result remains a recorded failure and may become conditionally non-blocking only through a typed quarantine attribute that binds the exact failed test to a verified existing owner Issue, trusted HEAD-failure evidence, trusted PASS evidence from the recorded merge-base, and a matching durable reference in the PR body or PR comment. The gate must reject unknown, partial, handwritten-only, or implicitly skipped quarantine evidence.
- FR-037: `pr.create`, `pr.edit`, and `pr.ready` JSON operations must enforce PR Handoff Gate for producing-work Execution sessions. Skill guidance is not sufficient; canonical operations must refuse unsafe handoff themselves.
- FR-038: Exemptions for non-producing flows such as release/docs/chore must be typed, tested policy profiles with their own evidence requirements. There must be no generic agent-supplied “skip evidence” escape hatch.
- FR-039: Completion/PR gate rejections caused by missing/stale evidence must feed the #3164 self-improvement capture helper with stable dedupe after repeated violation（#3164 Retirement 後は capture 先の扱いを同 SPEC の置換経路に従う）
- FR-040: Autonomous mode may satisfy User Verification Result only through a monitor-signed autonomous gate record bound to reviewed SHA and branch-protection/CI/review evidence. Agent-supplied `skipped(autonomous-mode)` must be rejected

### Authorized Ownership Transfer and Trusted Evidence Store（FR-041〜FR-047）

- FR-041: Execution Control Record must support authorized ownership transfer with reason, previous session id, next session id, timestamp, and writer identity. Completion by a non-owner session must be rejected unless this transfer exists
- FR-042: Launch/start gates must detect concurrent active Execution Control Records for the same owner and reject or require explicit transfer; silent duplicate ownership is not allowed.
- FR-043: Verification and execution evidence must live in a Trusted Evidence Store written only through dedicated control-plane operations or runner paths. Direct agent file edits to evidence/state paths must be blocked where hooks can observe them.
- FR-044: Evidence records must be tamper-evident. Completion/PR gates must reject records with invalid hash chain/signature, missing writer identity, mismatched session/owner/HEAD, or direct-file-edit footprints
- FR-045: The trusted verification writer must be `gwt-verify`, an E2E/managed-hook lifecycle runner, or monitor autonomous control plane. A generic agent-supplied `verification.record` operation must not exist unless it enforces the same trusted writer constraints.
- FR-046: PR handoff evidence must include the ownership transfer chain when the completing session differs from the launch session
- FR-047: Rejected tamper/concurrent-owner attempts must feed self-improvement capture and Board-visible diagnostics without exposing secrets or enabling bypass

### User Verification Provenance and Matrix Coverage（FR-048〜FR-057）

- FR-048: User Verification Result must be represented as a trusted User Verification Record. `confirmed`, `skipped`, and `n/a` must not be accepted from agent prose, PR body text, or free-form completion manifests
- FR-049: `confirmed` records must include user/source identity, owner, session, HEAD/diff fingerprint, surface/URL/導線, timestamp, and artifact references such as screenshot or log where applicable.
- FR-050: `n/a` must be computed from changed-surface classification and verification plan. Agent-supplied `n/a` is not authoritative
- FR-051: `skipped(<reason>)` is accepted only from explicit user skip flow or monitor-signed autonomous gate. It must include reason, source, owner, HEAD/reviewed SHA, and timestamp.
- FR-052: `gwt-verify` must emit a Verification Plan Record before execution and a Coverage Map after execution. Both must be stored in the Trusted Evidence Store and bound to session/owner/HEAD
- FR-053: Completion/PR gates must validate Coverage Map completeness against the Verification Plan. Inconclusive items are not pass. Typed Quarantined Failures are a distinct auditable disposition rather than PASS: every failed test must remain in the Coverage Map and command result, and completion/PR gates may accept that disposition only after owner Issue existence, merge-base PASS versus HEAD failure, Verification Run Record identity, and matching PR body or durable PR comment reference are all machine-validated. One missing or unverifiable condition keeps the overall gate blocking.
- FR-054: Verification Plan derivation must include changed files/surfaces, owner acceptance scenarios, `tasks`／bundled-required owners, project AGENTS/CLAUDE requirements, runner inventory, and required E2E/user verification classification
- FR-055: Test/gate/config changes must trigger heightened verification and cannot rely solely on the modified gate's own success result
- FR-056: Automated E2E evidence and User Verification Record are separate evidence types. Completion gates must require both when the plan says both are needed
- FR-057: Rejected fake/narrow/inconclusive verification attempts must feed self-improvement capture after repeated violation with stable dedupe and actionable diagnostics

### Active Execution Artifact Revision Gate（FR-058〜FR-066）

- FR-058: Execution Control Record must store Owner Artifact Snapshots for the Primary owner and all bundled-required owners at launch and after each accepted refresh
- FR-059: `issue.spec.edit`, Issue/SPEC update operations, and issue cache refresh/pull must produce or expose Artifact Revisions that include updated_at, section/body hashes, labels, acceptance digest, and tasks digest where available.
- FR-060: Completion and PR gates must refresh or validate latest owner Artifact Revisions before accepting evidence. They must reject stale snapshots for Primary or bundled-required owners.
- FR-061: Owner artifact updates during active Execution must mark the corresponding Execution Control Record as stale and record changed owner/sections/revision.
- FR-062: Execution must provide an explicit refresh/adopt operation that loads latest owner artifacts, records impact classification, and regenerates Verification Plan / Coverage Map requirements when needed.
- FR-063: Artifact Update Impact defaults to blocking when missing or ambiguous. Only typed `reference-only` / `comment-only-no-scope-change` / `dependent-follow-up` classifications may avoid re-verification, and they must be machine-readable.
- FR-064: Verification Run Records and User Verification Records must bind to Owner Artifact Snapshot revision in addition to HEAD/diff fingerprint. Evidence for an older owner revision is stale after artifact updates.
- FR-065: Intake updates that affect active Execution owners must surface Board/diagnostic notification to the owning Execution session and include changed owner, changed section, old revision, new revision, and suggested refresh command.
- FR-066: Repeated attempts to complete or PR handoff against stale owner artifacts must trigger self-improvement capture with stable dedupe

### Artifact Update Atomicity and Freshness Gate（FR-067〜FR-076）

- FR-067: Issue/SPEC mutation operations that can affect active Execution owners must require or derive a fresh remote Expected Artifact Revision before writing. Local cache may optimize reads but must not be authoritative for active-owner mutation or completion/PR gates.
- FR-068: Active-owner artifact updates must acquire an Artifact Write Lease keyed by owner kind/number. A second gwt-originated writer must conflict or wait through an explicit retry policy; silent last-writer-wins is not allowed.
- FR-069: `issue.spec.edit` and related Issue/SPEC update JSON operations must accept and/or internally bind expected owner revision metadata, section hashes, and writer session id, and must expose the committed Artifact Revision on success.
- FR-070: Multi-section owner updates must be represented as one Artifact Write Transaction. Execution refresh/completion/PR gates must reject in-progress, aborted, failed, or partially committed transactions.
- FR-071: If the backing GitHub mutation path cannot provide CAS-equivalent safety for active-owner writes, the operation must fail closed or record a blocking `conflict_repair_required` state. It must not claim a clean successful update when concurrent external writes could have been overwritten.
- FR-072: Successful artifact writes must perform remote post-write readback, parse section markers, verify changed section hashes/body/comment hashes, update the cache from the remote snapshot, and persist the committed revision in the trusted control plane.
- FR-073: Active Execution stale marking must happen from committed Artifact Write Transaction records, not from best-effort Board posts. Notification failures must be recorded separately and must not clear stale/conflict state.
- FR-074: Completion and PR gates must fetch or validate fresh remote owner revisions immediately before accepting evidence or mutating GitHub PR state. Cache-only validation is insufficient.
- FR-075: Low-level Issue/SPEC mutation operations must detect active owner scope and route through the transaction/freshness gate. There must be no raw mutation bypass for `issue.spec.edit`, structured SPEC edit, Issue body/label/comment edits, or future section writers.
- FR-076: Artifact update conflicts, CAS-unavailable blocks, partial transaction failures, and repeated stale completion attempts must feed self-improvement capture with stable dedupe and Board-visible diagnostics

### Runtime Stale Interruption and Legacy Backfill Gate（FR-077〜FR-085）

- FR-077: PreToolUse workflow policy must consult Execution Control Record state for linked producing-work sessions and deny mutating implementation/verification/PR-prep tools when state is `stale`, `conflict`, `transaction_in_progress`, `backfill_required`, `blocked`, or schema-incompatible.
- FR-078: UserPromptSubmit / SessionStart must inject a Runtime Stale Interruption context for stale/conflict/backfill-required Execution sessions, including owner, changed sections, old/new revisions, current state, and stale-safe next commands.
- FR-079: Stale-safe operation allowlist must be explicit and tested. It must allow read-only inspection, owner refresh/adopt/backfill, Board/diagnostics, memory/self-improvement, and blocked reporting while denying production source edits, verification runs that would create pass evidence, PR mutation, autonomous review/merge, and child execution launch.
- FR-080: Existing running/resumed sessions with linked Issue/SPEC but missing Execution Control Record must be detected at hook boundaries and canonical JSON gates. They must be backfilled from fresh owner snapshots or moved to `backfill_required`; absence of a control record is not a bypass.
- FR-081: `workflow_bypass` and legacy hook fail-open policy must not bypass stale/conflict/backfill-required owner control for producing-work mutations or PR/completion gates. Any emergency override must be typed, audited, non-default, and unable to mark work complete without full evidence.
- FR-082: Issue Monitor autonomous mode must pause review/merge/PR-ready/verification dispatch for stale or backfill-required owner state and require refresh/reverification before monitor-signed evidence is accepted.
- FR-083: Subordinate or resumed sessions linked to the same Primary owner must inherit the Primary Execution Control Record state or perform authorized transfer/adoption before mutating work
- FR-084: Execution Control Record schema/version incompatibility must be detected by runtime hooks and final gates. Mutating work may be blocked with repair instructions; completion/PR gates must fail closed until migration/backfill succeeds.
- FR-085: Runtime stale interruption, legacy backfill blocks, bypass attempts, and autonomous stale pauses must feed self-improvement capture after repeated violation with stable dedupe and Board-visible diagnostics.

### Repo-Scoped Execution Control Store and Recovery Gate（FR-086〜FR-095）

- FR-086: Execution Control Records, Verification Run Records, User Verification Records, Artifact Write Transactions, write leases, ownership transfer chains, and completion/blocked evidence must use a repo-scoped trusted store keyed by normalized repo identity. Worktree-local skill state must not be authoritative for producing-work gates.
- FR-087: Launch, hook, Issue/SPEC mutation, verification, completion, and PR JSON operations must resolve the same repo-scoped store via `GWT_REPO_HASH` or repo identity detection. If identity is missing or ambiguous for an active GitHub owner, producing-work gates fail closed with repair instructions.
- FR-088: Store health validation must run at runtime hook boundaries and final JSON gates. Missing store, unreadable records, broken tamper chain, stale schema, inconsistent lease/transaction state, or writer mismatch blocks mutating work/evidence acceptance/PR mutation until repair succeeds.
- FR-089: Worktree-local `.gwt/skill-state` remains allowed only as a convenience cache for skill lifecycle UX. Completion/PR/verification/stale gates must ignore local success when repo-scoped control state disagrees or is unavailable.
- FR-090: Recovery/backfill must reconstruct only minimal owner/session/snapshot/blocking state from trusted sources. It must not fabricate passing verification, E2E, user verification, or completion evidence from logs, Board prose, or agent summaries.
- FR-091: Retention/GC policy must preserve active/open owner records, records referenced by PRs, unresolved conflicts, artifact transaction history needed for stale detection, and tamper-evident chain roots. GC of expired completed records must be audited and non-blocking for active owners.
- FR-092: Cross-worktree event fanout must notify active sessions after repo-scoped stale/conflict/transaction state changes, but all gates must also pull the store directly. Notification failure is diagnostic only and cannot clear blocking state.
- FR-093: Legacy worktree-local execution/evidence files must be migrated or backfilled through typed operations. If migration cannot prove trust/provenance, the session becomes `backfill_required` and must re-run required verification.
- FR-094: Direct agent writes to repo-scoped execution/evidence store paths must be denied by hook policy where observable and rejected by tamper validation where not observable. Approved gwtd operations/runners are the only writers for trusted records.
- FR-095: Store health failures, detached-identity attempts, unsafe legacy imports, GC mistakes, repeated fanout failures, and local-state override attempts must feed self-improvement capture with stable dedupe and Board-visible diagnostics.

### Remote Owner Freshness Gate（FR-096〜FR-105）

- FR-096: Execution Control Record must store Remote Owner Freshness Tokens for Primary and bundled-required owners separately from Issue cache/index freshness. Tokens include owner revision, validated_at, expires_at, source, network/auth/rate-limit metadata, and validation outcome.
- FR-097: Producing-work PreToolUse, UserPromptSubmit/SessionStart interruption, verification evidence acceptance, autonomous monitor tick, and child execution launch must require a current owner freshness lease or a successful remote stale pull. Expired/missing freshness is stale-safe only.
- FR-098: Remote stale pull must compare latest remote Artifact Revision against the stored Owner Artifact Snapshot and mark Execution stale on mismatch even when no local Artifact Write Transaction or repo-scoped fanout event exists.
- FR-099: Issue cache TTL, search index health, and startup fail-open freshness must not satisfy Execution owner freshness. Cache may seed display and repair context, but active-owner gating must use remote validation or a current Remote Owner Freshness Token.
- FR-100: Network/auth unavailable, GitHub API failure, rate-limit, remote parse failure, or ambiguous owner revision while freshness is expired/missing must produce `remote_freshness_unknown` / typed blocked state. Mutating work, pass evidence, completion, and PR mutation fail closed; read-only diagnosis and blocked reporting remain allowed.
- FR-101: Completion and PR gates must never rely solely on freshness token TTL. They always perform immediate fresh remote owner validation or fail closed before accepting evidence or mutating GitHub PR state.
- FR-102: Freshness validation must cover all bundled-required owners independently. Any owner with stale, expired, unknown, parse-failed, or rate-limited freshness blocks the Primary Execution scope until refresh/reverify or typed scope reclassification.
- FR-103: Runtime freshness polling must be bounded and UX-aware. Hooks may use local token checks in hot paths; expired tokens should produce a deterministic stale-safe denial/refresh command or a bounded remote check, not unbounded synchronous GitHub work on every tool call.
- FR-104: Remote freshness failures, rate-limit blocks, offline blocked exits, external update stale pulls, repeated attempts to bypass expired freshness, and cache-TTL misuse must feed self-improvement capture with stable dedupe and Board-visible diagnostics.
- FR-105: E2E/managed lifecycle coverage must include cross-machine/GitHub-UI-style owner update, expired token, offline/network failure, rate-limit block, bundled-required owner freshness, parse failure, runtime stale interruption, refresh/reverify, and final PR fresh validation.

### PR Lifecycle Evidence and Merge-Readiness Gate（FR-106〜FR-116）

- FR-106: PR creation, edit, ready, Deliver, future merge, and merge-watch paths must create or update a PR Lifecycle Evidence Record in the trusted repo-scoped store. The record must bind PR number, owner(s), execution/evidence ids, head SHA, base/merge-base snapshot, owner revisions, CI/check rollup, review state, user/autonomous verification ids, timestamps, and PR body evidence hash.
- FR-107: `pr.create`, `pr.edit`, `pr.ready`, Deliver/auto-merge handoff, future `pr.merge`, and merge-watch tick must run a Merge-Readiness Gate that compares current GitHub PR state with the trusted lifecycle record before mutating PR state or treating merge readiness as valid.
- FR-108: PR head SHA, diff fingerprint, or head branch force-push drift invalidates Ready Evidence Lease and all HEAD-bound verification/user/autonomous evidence. Current evidence must be regenerated for the new HEAD before Ready/merge.
- FR-109: Base branch advance, merge-base change, mergeability conflict, or target branch change invalidates local verification unless trusted evidence explicitly covers the current merge context. Required CI on the current commit/merge ref may satisfy only the CI portion, not owner/user verification by itself.
- FR-110: CI/check rollup must be current, non-vacuous, and success for all required checks before Ready/merge. Pending, failing, missing, neutral/unknown where not explicitly allowed, skipped required checks, and vacuous green block. No-CI policy must be typed, non-autonomous, and recorded.
- FR-111: Review state must be part of Merge-Readiness Gate. Requested changes, missing required approvals, unresolved actionable review threads, stale review on old SHA, or review API unknown state block Ready/merge.
- FR-112: Owner artifact revision and Remote Owner Freshness gates continue after PR creation and Ready transition. Owner or bundled-required owner drift invalidates PR lifecycle readiness and requires refresh/reverification or typed scope reclassification.
- FR-113: Stale detected after Ready must produce a Visible Merge Blocker where possible: Draft conversion when safe, `DO NOT MERGE` title marker, blocking comment/status/check, and Board diagnostic. Lack of GitHub permissions to mutate PR must be recorded and still blocks local gwt merge/ready/deliver operations.
- FR-114: PR body evidence metadata is advisory and tamper-checked against the trusted store. Missing, edited, duplicated, or inconsistent metadata cannot satisfy gates and must trigger reconstruction or block.
- FR-115: Repeated attempts to Ready/merge against PR lifecycle drift, bypass CI/review/base drift, ignore visible blocker failures, or rely on PR body prose as evidence must feed self-improvement capture with stable dedupe.
- FR-116: E2E/managed lifecycle coverage must include PR create -> Ready -> new push/force-push -> stale visible blocker -> reverify -> Ready again -> base advance -> CI fail/pending -> review requested-changes -> owner drift -> metadata tamper -> final Ready/merge block/pass matrix.

### Protected Transport and Mutation Sink Control（FR-117〜FR-126）

- FR-117: gwt must classify GitHub/SCM mutation sinks across `gh`, `gh api`, `curl`/HTTP clients, `hub`, `git push`, GraphQL mutations, REST endpoints, branch/tag/ref/status/check/review/release/protection/content mutations, and known helper scripts. The classifier must distinguish read-only operations from mutation sinks.
- FR-118: Mutation sinks that affect gwt-owned Issue/SPEC/PR/branch/release/check/protection state must require a current Authorized Transport Intent issued by the control plane. No generic Bash command may satisfy completion, PR readiness, merge, or artifact update gates by mutating remote state directly.
- FR-119: Authorized Transport Intent must bind operation kind, owner(s), PR/issue/ref, expected HEAD/base/owner revision, allowed command shape or wrapper identity, writer session, expiry, single-use nonce, and post-readback requirements.
- FR-120: Approved transport wrappers for `pr.create`, `pr.edit`, `pr.ready`, `pr.draft`, Deliver/auto-merge, future `pr.merge`, issue/spec update, release, and branch push must issue and consume intents, run the mutation, then perform remote readback before reporting success.
- FR-121: `gh pr merge` / auto-merge enablement, direct merge REST/GraphQL, protected/default branch push, force push, tag push, branch delete, check/status mutation, branch protection/ruleset mutation, and repository content mutation must be denied by default outside trusted wrappers.
- FR-122: `git push` policy must be ref-aware. It may allow read-only fetch and approved feature branch push only with owner-bound intent or typed non-producing profile; default branch, protected branch, force, delete, and tag pushes require stronger explicit intents and server-side backstop verification.
- FR-123: Server-side backstop checks must cover branch protection/rulesets, required checks, restricted merge/direct-push rights, token scope, and auditability for autonomous/high-risk flows. If local hooks cannot prove enforcement, final gates fail closed or require human/admin setup
- FR-124: Mixed-version or missed PreToolUse blocks must be repaired by remote readback. Completion/PR/merge/freshness gates must detect unexpected remote mutation, mark evidence stale/tampered, and refuse to treat it as trusted transport.
- FR-125: Out-of-band mutation denials and detected remote mutation drift must provide recovery guidance to the canonical JSON operation or gwt transport wrapper, not just a generic block message.
- FR-126: Repeated out-of-band mutation attempts, script-wrapped bypasses, stale intent reuse, missing server-side backstop, and final-readback detection of untrusted mutation must feed self-improvement capture with stable dedupe and Board-visible diagnostics.

### Gate Decision Records and Gate Doctor（FR-127〜FR-137）

- FR-127: Every #3248 gate must emit or persist a Gate Decision Record for block/deny/stale/conflict/unknown/bypass outcomes. Records must include gate id, owner/session, operation, expected/current state, evidence refs, decision, recovery actions, diagnostic refs, and timing.
- FR-128: PreToolUse, UserPromptSubmit, Stop, completion, verification, PR, transport, owner freshness, store health, and autonomous gates must render actionable messages from the Gate Decision Record. Free-form prose without machine-readable recovery actions is insufficient.
- FR-129: A Gate Doctor JSON operation or equivalent CLI/surface must aggregate current Gate Decision Records for repo/session/owner/PR and output a Recovery Action Plan. It must integrate with #1935 hook health/doctor surfaces.
- FR-130: Recovery Action Plans must be typed and executable where possible: `execution.refresh_owner_context`, `gwt-verify --mode full`, `gwt-verify --mode pre-pr`, owner backfill/repair, store repair, user verification request, PR draft/blocker repair, transport intent refresh, or needs-human/blocked reporting
- FR-131: Repeated identical gate denials without state progress must be coalesced, counted, Board-visible at a useful milestone, and routed to self-improvement capture with stable dedupe
- FR-132: Hook hot paths must obey Gate Performance Budget. They may read local trusted state and freshness tokens, but must not perform unbounded remote calls, heavy index repair, large log scans, synchronous GUI fanout, or repeated store migrations. Slow diagnostics move to explicit doctor/refresh paths.
- FR-133: Gate diagnostics and status fanout must be quiet-by-default. Successful high-frequency checks should not flood logs, Board, or browser events; failed/suspicious states remain observable with enough detail for repair.
- FR-134: Enforcement modes must be explicit, auditable, and safe. Runtime observe/warn modes may help rollout, but final accepted evidence/completion/Ready/merge/trusted mutation gates for producing work must fail closed when required evidence is absent or stale.
- FR-135: Break-glass overrides must be typed, human-attributed where applicable, audited, time-limited, and unable to mark work complete, accept verification, Ready/merge PRs, or bless untrusted remote mutation
- FR-136: Mixed-version hook/binary/schema states must surface skew and repair commands through Gate Doctor and hook health. Missing enforcement cannot be reported as healthy; final gates must block or require repair.
- FR-137: E2E/managed lifecycle coverage must include block diagnostics, gate doctor output, recovery plan execution, repeated denial coalescing, break-glass limits, observe/warn rollout behavior, mixed-version repair, and hook performance budget assertions

### Prompt-to-Action Obligation and Evidence Settlement（FR-138〜FR-150）

- FR-138: gwt must add Action Obligation Records in the repo/worktree-scoped control state for user prompts, Action Bundles, assistant commitments, and Gate Recovery Action Plans. Records must include source, owner, lane, action kind, required evidence kind, session, timestamp, and settlement state.
- FR-139: `UserPromptSubmit` handling must classify prompts into typed obligations such as `issue_update_required`, `spec_update_required`, `execution_required`, `verification_required`, `pr_required`, `recovery_required`, `status_response`, or `question_answered`. A blanket dirty marker is insufficient by itself
- FR-140: Successful canonical actions must emit Action Evidence Records. Issue/SPEC operations require readback revision; execution/verification/PR actions require their trusted control-plane records; Board posts and natural-language answers are coordination evidence only.
- FR-141: Stop and completion gates must reconcile open obligations against Action Evidence Records. Natural-language final answers, PR body prose, Board posts, or handwritten summaries must not settle producing obligations
- FR-142: Stop handling must perform a bounded assistant commitment scan when a transcript path is available. Promissory Answer patterns create or validate obligations and block when required evidence is missing, stale, failed, or mismatched
- FR-143: Failed, partial, stale, cross-owner, cross-session, or wrong-revision evidence must not settle obligations. Settlement failures must produce Gate Decision Records and recovery actions
- FR-144: Non-producing question/status prompts may be closed by typed `status_response` / `question_answered` records only when no producing action is requested or promised. They cannot substitute for Issue/SPEC, execution, verification, PR, or recovery evidence.
- FR-145: Action Bundles and Intake handoff must carry unresolved producing obligations into the Primary Execution Owner launch context, including bundled-required owner obligations and dependent-follow-up deferrals.
- FR-146: Execution completion and PR handoff must reject open producing obligations unless they are settled by trusted evidence or explicitly deferred/blocked with machine-readable owner, reason, and next action
- FR-147: Gate Doctor Recovery Action Plans must create recovery obligations, and `execution.refresh_owner_context`, reverify, store repair, backfill, PR blocker repair, user verification request, and transport intent refresh must emit settlement evidence.
- FR-148: Transcript-derived obligation detection must obey privacy and performance budgets: bounded latest-turn scan, no full transcript persistence, digest/excerpt-only diagnostics, and no large synchronous log scan in hot paths.
- FR-149: Repeated answer-only, promissory-without-evidence, stale obligation, failed settlement, or overbroad classifier blocks must feed self-improvement capture with stable dedupe and Board-visible diagnostics
- FR-150: E2E/managed lifecycle coverage must prove prompt-to-action obligation creation, non-producing answer pass, promissory answer block, successful evidence settlement, failed/partial action non-settlement, cross-lane Action Bundle propagation, Gate Doctor recovery settlement, and final completion/PR rejection for open obligations

### User Directive Epochs and Phase Delivery Contracts（FR-151〜FR-170）

- FR-151: gwt must add User Directive Records and Directive Epochs, and bind Action Obligations, Action Bundles, Recovery Action Plans, Execution Control Records, Verification Evidence, PR Lifecycle Evidence, and accepted completion evidence to the active epoch
- FR-152: UserPromptSubmit / Intake classifiers must recognize cancel, withdraw, pause, replace, ignore-previous, scope-shrink, scope-expand, split-follow-up, and priority-change directives.
- FR-153: Action Obligation settlement must support `cancelled`, `superseded`, `scope_update_required`, and `needs-human-conflict` states with `superseded_by`, `cancelled_by`, source, reason, timestamp, and scope delta.
- FR-154: Source Precedence Gate must define conflict handling between explicit user directives, safety gates, Intake artifacts, Issue Monitor, autonomous monitor, and agent prose. Ambiguous contradictions fail closed as `needs-human`
- FR-155: Action Bundles and Recovery Action Plans must carry Directive Leases bound to directive epoch, owner revision, gate decision id, phase slice, expiry, and required readback. Stale or expired leases cannot settle obligations.
- FR-156: Execution Control Records must support `paused_by_user`, `cancelled_by_user`, `scope_update_required`, and `directive_conflict` states. PreToolUse, verification acceptance, completion, PR Ready, Deliver, merge, and autonomous monitor gates must respect them.
- FR-157: Final gates must validate that all accepted evidence belongs to the current active directive epoch and phase contract. Evidence produced for cancelled, superseded, expired, or different-priority directives is stale.
- FR-158: #3248 must use Phase Delivery Contracts for P7A/P7B/P8/P9/P10/P11 or successor slices. A phase can be Ready only when its own required tasks/tests/E2E and prerequisite phase contracts are satisfied; later dependent phases must not be hidden as completed.
- FR-159: Each phase contract must state Ready vs Draft-only behavior. If enforcement gate prerequisites are not yet implemented, high-risk flows remain blocked or Draft-only rather than claiming full enforcement.
- FR-160: gwt-plan-spec／launch context must provide a traceability map from active acceptance scenarios and FRs to tasks, tests, E2E artifacts, and related-owner classifications. Missing traceability blocks Execution launch or completion
- FR-161: `gwt-plan-spec`, Execution launch, and Issue Monitor must create Artifact Operability Records for oversized owners, including owner id, phase slice, section byte sizes, routing locations, comment ids/parts, content hashes, payload/token budget, read/write strategy, parse/readback status, largest chunk size, and last verified revision.
- FR-162: Execution launch for #3248 must require a valid `phase_slice`, active Phase Delivery Contract, traceability map, related-owner classification, and expected artifact hashes. Missing or stale phase data blocks launch and completion.
- FR-163: Execution launch must pass a compact Phase Launch Packet rather than full oversized sections by default. The packet must include phase slice, active AS/FR/task ids, required tests/E2E, prerequisites, related-owner stance, artifact refs, expected hashes, and refresh/readback commands.
- FR-164: `issue.spec.edit`, `issue.spec.section`, `issue.spec.read`, `gwt-plan-spec`, launch materialization, completion, and PR gates must reject stale expected hashes or failed split integrity before using or mutating a section
- FR-165: Oversized section writes must fail closed unless guarded by an Oversize Write Guard with supported split transport, post-write readback, split manifest/integrity verification, and repair diagnostics
- FR-166: Phase matrix and launch context must distinguish phase-local E2E evidence from full lifecycle completion. Broad lifecycle tasks such as T-238 and T-253 remain partial evidence until every dependent gate in the matrix exists and is verified.
- FR-167: P7A completion claims must be restricted to intake artifact gate runtime behavior, #3164 capture helper, single-primary launch context, and evidence reporting. Mechanical completion/PR enforcement must not be claimed unless P8/P10 slices are included and satisfied
- FR-168: FR-138..FR-150 typed obligations supersede FR-016 coarse dirty-marker behavior once implemented. Before that, FR-016 must apply only to curation/producing prompts, not pure status/question prompts
- FR-169: Board/PR/final handoff for large SPEC owners must be inspectable as both human text and JSON, showing packet id, owner revision, section hashes, split refs, omitted oversized content, phase-local coverage, and exact recovery/readback commands
- FR-170: Repeated oversized write failures, split integrity failures, full-section launch attempts, stale cache readbacks, reviewer-uninspectable handoffs, or phase-slice-less launches must feed self-improvement capture with stable dedupe

### Independent Intake Inspection（FR-171〜FR-178）

- FR-171: Intake workflows that create/update Issue/SPEC/plan/tasks or produce Execution-driving Action Bundles must create an Intake Inspection Snapshot before final completion. The snapshot must include owner id, section hashes, readback refs, directive epoch, phase slice, Action Bundle summary, and timestamp.
- FR-172: gwt must support Independent Intake Inspection as a first-class required step. The default path should use bounded subagent review when available; fallback paths must still produce independent review evidence or a typed waiver
- FR-173: Inspection reviewers must be read-only by contract. Tooling must prevent or reject Issue/spec edits, Board posts, git mutations, PR operations, Work updates, and implementation changes from inspection agents
- FR-174: Inspection findings must be structured with severity, section, AS/FR/task refs, risk category, explanation, and proposed fix or disposition
- FR-175: Intake completion must require a Finding Disposition Ledger. Critical findings may close only with accepted artifact updates and readback evidence, or an explicit deferred/blocked owner with user-visible rationale
- FR-176: Inspection status and unresolved finding summaries must be included in Phase Launch Packets, Action Bundles, Board handoffs, and Gate Doctor output for the affected owner
- FR-177: Inspection waiver must be typed, audited, time-limited, and user-visible. Waivers cannot create pass evidence for high-risk changes affecting Execution launch, owner routing, PR/verification gates, or user directive obligations.
- FR-178: Repeated missing inspection, ignored critical finding, answer-only disposition, stale snapshot review, or unjustified waiver must feed self-improvement capture and Stop/completion blocking with stable dedupe

### Forced Skip Permission Launch Contract（FR-179〜FR-187）

- FR-179: Execution Control Record must store the Permission Mode Decision for the launch: provider, source profile id, skip permission forced/effective, provider support result, custom skip args/config overlay, policy reason, timestamp, and any unsupported/dropped-flag diagnostic
- FR-180: Execution launch materialization must force `skip_permissions=true` and run Execution Permission Readiness before prompt injection. If the provider/custom agent cannot express skip permissions or the generated command/config drops the skip flag, launch must fail closed with a Gate Decision Record and concrete recovery action
- FR-181: Start Work, Issue Monitor, `gwt-build-spec`, and `gwt-fix-issue` must use the same permission-readiness validator. No launch path may honor user/profile/last-settings values that disable `skip_permissions` for linked producing-work Execution.
- FR-182: Provider support must be explicit and tested. Built-in providers must map skip permission to their canonical flag/config (`--yolo`, `--dangerously-skip-permissions`, OpenCode permission overlay, or equivalent). Custom agents must either provide `skip_permissions_args` / supported overlay metadata or be classified as unsupported for Execution launch.
- FR-183: gwt must not expose or accept a skip-less interactive permission mode for linked producing-work Execution sessions. A provider permission prompt after launch is a regression, not an accepted waiting state, and cannot settle verification, completion, PR, Deliver, or merge gates.
- FR-184: Enabling skip permissions satisfies only provider tool-permission continuity. It must not be treated as permission to bypass Issue/SPEC owner gates, user verification, PR review, CI, transport authorization, or branch protection
- FR-185: Permission-readiness blocks and prompt-stop detections must surface through Gate Decision Records, Issue Monitor inbox/status, action logs, and Gate Doctor with a recovery plan: select a supported provider, configure custom-agent `skip_permissions_args`, or repair the launch materialization that dropped the forced skip flag.
- FR-186: Repeated hidden permission-prompt stops, dropped skip flags, unsupported provider launches, or agent claims of completion after a permission prompt stop must feed `issue-spec-workflow` self-improvement capture with stable dedupe
- FR-187: Phase Launch Packets and #3165 Issue Monitor status must include permission readiness summary so the primary Execution agent and user can see whether the launch is `skip_forced_ready` or blocked before work begins.

### Artifact Lint and Inspection Evidence（FR-188〜FR-193）

- FR-188: gwt は決定論 artifact lint を提供しなければならない。最低限のチェック: FR/AS/T 番号の連続性と重複、Traceability 表と FR 定義の相互整合（表にあるが定義が無い・定義があるが表に無い）、Amendment が参照する supersede 対象へのインライン注記の有無、section マーカーと roundtrip 健全性。lint は Intake Inspection Snapshot 確定の前段で必須実行され、結果は snapshot に記録される。
- FR-189: Independent Intake Inspection の reviewer checklist は最低限以下を含まなければならない: supersede インライン注記の確認、cross-SPEC 矛盾の検索 evidence（gwt-search の実行記録）、GitHub 実体 readback evidence、specced-but-unwired の検証（production call site の grep evidence）。
- FR-190: Intake の完了 evidence は GitHub 実体 readback を必須とする。ローカル cache の再読だけでは完了 evidence として不十分とし、特に bypass 経路（手動エスケープ・ユーザー実行スクリプト）で書き込んだ場合は適用後の pull + 検証を省略してはならない。
- FR-191: managed hook が block を返す際、gwt は block 理由（gate id または block 文言の signature）を query に work-notes memory と open gwt Issue を検索し、上位ヒットの見出し・Issue 番号・回避策要約を deny 出力末尾の「Known workarounds」節として同梱しなければならない。検索は fail-open（index 不在・検索失敗・時間上限超過時は現行文言のまま返す）とし、deny 応答への追加遅延に明示的な上限を設ける。
- FR-192: deny 出力の recovery 案内は LaneProfile を参照し、当該 lane で実際に実行可能な操作のみを提示しなければならない。intake lane では単一 gwtd JSON envelope による Issue/SPEC 登録・更新、tasks 配下の bookkeeping、ユーザー実行への委譲手順を提示し、owner link を前提とする到達不能な導線を提示してはならない。（lane 廃止後は session 種別ごとの到達可能性として読み替える）
- FR-193: 同一 signature の block が反復し self-improvement capture（FR-131）が candidate を保持している場合、後続の同一 signature deny 出力には当該 candidate の sanitized summary と occurrence 回数を同梱しなければならない（記録された失敗が次の失敗地点で自動的に再配布される）。

### Archived continuation（FR-194〜FR-215）

- FR-194〜FR-215: 2026-07-09〜2026-07-24 の archived continuation index により、already-delivered な lint、recovery、verification、settlement、execution-control 契約として、元の Issue/PR evidence と current plan/tasks sections が保持する。本転記では範囲指定のまま記録し、再定義しない

### Bundled continuation authority mirror（FR-216〜FR-268）

- FR-216〜FR-222: Provide bundled generation lineage, Session binding, Host capability, operation identity, readiness/probe/fence/activate ordering, rollback, idempotency, and frontend outcome support required by primary #2359
- FR-223〜FR-225: Support legacy Blocked successor import, durable restart recovery, retryable exact cleanup, canonical repository/root validation, and atomic Session persistence
- FR-226〜FR-228: Authenticate PR and Host mutation from exact durable authority, terminalize genesis failure without an Active ghost, and enumerate bounded pending-only recovery records
- FR-229: Treat durable Session as an optional resume/configuration seed and allow the primary projection-only normal-mode handoff without inventing model/runtime/permission settings
- FR-230: Mirror primary FR-599 canonical continuation authority: exact explicit owner kind, independent path/branch comparison with normalized aliases, exact Session discovery identity, activation-time Work revalidation, and durable Prepared candidate discovery without process memory
- FR-231: Mirror primary FR-600 exact candidate binding cleanup and worktree-global current-owner activation CAS, including per-ref Session authentication and foreign-repository rejection
- FR-232: Mirror primary FR-601 pre-repair capability/ref/branch proof and common Host built-in runner health/fallback contract without changing Custom or Docker commands
- FR-233: Every required or recommended User Verification handoff must begin with a Verification Target Card containing owner Issue/SPEC, Work Purpose, Success Goal, requesting agent/session stable ID, branch, absolute worktree, commit, runtime-specific Prepared Instance ID, and reachable URL or explicit non-URL launch target.
- FR-234: Work Purpose and requesting agent/session must distinguish agents that share an Issue, branch, worktree, or commit. Prepared Instance ID must name the exact runtime by PID, window/pane ID, port, or stable invocation label and state that it was launched from the target checkout. No single bare field is sufficient identity.
- FR-235: The four-step build → launch → navigate → observe route must use concrete commands and affordance names from the prepared target. Build must state the exact command and result already completed by the agent, launch must focus the exact Prepared Instance ID rather than start a second runtime, and observe must state the result that proves the Success Goal.
- FR-236: Expected, Edge, and Regression manual checks must each use an Action → Expected format. Generic requests to confirm, check, or verify without both parts do not satisfy the contract.
- FR-237: A Manual Feasibility Gate must exclude checks that the prepared environment cannot reproduce. Such boundaries must be reported as Automated-only Evidence, including the exact command and named scenario that covers them. Every scoped boundary must map to a reachable manual check or an Automated-only Evidence item that matches a PASS entry in Executed; otherwise Overall is FAIL.
- FR-238: Canonical and materialized Claude/Codex `gwt-verify` assets must preserve this handoff contract byte-for-byte and enforce it with managed asset contract tests.
- FR-239: Launch classification must use cached owner state plus a local source-surface/base containment check. Closed + zero-source-surface defaults to Inspection; ambiguity fails to Inspection rather than producing work
- FR-240: The UI and launch API must expose an explicit follow-up intent. Only that intent may create a fresh same-owner generation for a delivered owner, and it must not mutate GitHub Issue state
- FR-241: `execution.no_action` must be a typed, idempotent, session/binding-authorized terminal outcome with a non-empty reason, machine-proven zero source surface, immutable predecessor hash, exact provisional assignment cleanup, and machine-local trusted persistence. It must bypass Work-event Git settlement only because it proves that no deliverable source Work exists.
- FR-242: A side-effect-free Host contract preflight must complete before genesis/successor generation, Session execution binding, Work projection, capability issuance, or obligation creation. Missing/incompatible Host contracts must return structured expected/actual authority information and a user-actionable update/restart path without local authority fallback.
- FR-243: Stop, action-obligation, verification, and PR gates must recognize trusted No Action as a successful non-delivery terminal outcome while continuing to refuse PR mutation and completion claims for Blocked, ambiguous, foreign, dirty, or changed-surface executions, except the narrowly bound Ready-create delivery evidence specified in the Issue #4214 addendum.
- FR-244: Every new or changed blocking gate must define all four merge-acceptance elements: an agent-reachable recovery operation, diagnostic visibility for the requirement and current state, a positive test for the invalid state, and a false-positive negative test for legitimate work.
- FR-245: Planning and verification guidance must treat a missing Blocking Gate Acceptance Bundle element as a quality-gate failure. A PR containing such a gate must not become Ready or merge until all four elements have readback-verifiable evidence.
- FR-246: Warning-only diagnostics are not blocking gates. They must remain non-blocking and must not be presented as satisfying or requiring the Blocking Gate Acceptance Bundle unless they are changed to deny progress.
- FR-247: Participating operations must preserve their local outcome and may add only effect, cause, stable fingerprint, retryability, target state/generation, audit, and operation-local recovery-probe metadata. A central operation/outcome registry, central recovery engine, or universal governance store is forbidden.
- FR-248: Effect classification must distinguish Observe, Reversible, and Protected. Draft create/edit is Reversible. Ready, merge, release, verified completion, authority/integrity/managed identity, destructive/irreversible mutation, append-only external messaging, and review resolution are Protected.
- FR-249: Cause classification must distinguish structural/transient governance failure, external wait, not-ready, authority, integrity, managed identity, and domain-invalid. Transient fingerprint binds operation, cause, repository/target, relevant state, and generation; success or any bound fact change resets it.
- FR-250: Suspendible soft obligations must suspend on first structural failure or third consecutive identical transient fingerprint. Authority, integrity, managed identity, destructive/irreversible effect, and protected evidence must never suspend. Suspension audit uses the owning integrity-protected record; a central counter ledger is forbidden.
- FR-251: Stop must use typed findings and a two-phase evaluation/commit contract. All active checkers evaluate once, findings aggregate deterministically, each capture/refresh commits at most once, and one response contains warnings, suspensions, protected blockers, and reachable recovery. First-block return is not acceptance-compliant.
- FR-252: Semantic classification must resolve target repository, operation, and effect. Initial rollout is observation-only for observe/non-destructive behavior and may not create a new protected deny. Shell analysis is never final authorization.
- FR-253: Protected transport must use an exact single-use Authorized Transport Intent after canonical authority/readiness checks. Consumer fences before transport and exact readback determines success; failed/unknown attempts cannot replay. Writer, consumer, readback, and classifier-driven protected enforcement must activate together. Existing auto-merge Prepared/Attempting journals remain their own SOT and must not double-send.
- FR-254: Work receipt authentication must reuse the authoritative execution-generation ledger contract that accepts an exact current binding or an authentic same-Session lifecycle prefix. It must not rewrite historical receipt bindings or reduce authentication to generation or binding identifiers.
- FR-255: `work_event_receipt_matches_current_generation` and every Work settlement mutation gate must consume the same authentication decision, including Session provenance, ledger-prefix integrity, lifecycle-only suffix, and takeover exclusion.
- FR-256: Prompt obligation classification may reinterpret only the exact ambiguous continuation prompt in an integrity-valid Completed generation as `Pr`. Explicit implementation/verification/Issue requests, Active or unmanaged state, unreadable or tampered authority, and all other prompts retain their existing classification. A repeated matching open obligation may migrate only from `Implementation` to `Pr` under that same Completed context.
- FR-257: `build.abort` は、active build state と exact same-session／same-owner の terminal Blocked Execution を証明できる場合に限り、current Active binding を要求せず canonical Discard terminalization を実行できなければならない。foreign／stale／corrupt／Completed は許可しない
- FR-258: `build.complete` の current binding、fresh verification、Work receipt、obligation gate は一切緩和してはならない
- FR-259: `execution.status` は same-session の active build state が terminal Blocked と併存する場合のみ `build.abort` を `available_recoveries` に追加し、`execution.blocked` は残存 lifecycle と次の操作を明示しなければならない。
- FR-260: canonical `gwt-execute` guidance は、実装不能時に build lifecycle が active なら `build.abort` を先に実行し、その後 `execution.blocked` で ECR を settle する順序を規定しなければならない。
- FR-261: canonical `pr.create` は non-Release の `draft:false`（省略 default を含む）を external mutation 前に拒否し、Draft create と review convergence の recovery path を machine-readable envelope に含めなければならない
- FR-262: Release PR exemption は exact `base=main`／`head=develop` の create に限定し、既存 Release PR gate と挙動を変更してはならない
- FR-263: canonical `pr.ready` は GitHub Reviews API と reviewThreads API の current readback を行い、submitted CodeRabbit review の欠落または unresolved thread の存在を fail-closed で拒否しなければならない。outdated thread も未解決なら blocker とする。
- FR-264: review preflight の API/parse failure、unknown author、または不完全 record は pass にしてはならない。拒否時は Ready transport と PR obligation settlement を実行しない
- FR-265: `gwt-manage-pr` の SKILL.md、`references/create-flow.md`、`references/deliver-flow.md` と `gwt-execute` は、通常 PR を常に Draft 作成し、CI/CodeRabbit review/thread 対応後に担当 agent が `pr.ready` を実行する手順へ更新しなければならない。skill 本文は英語を維持する。
- FR-266: canonical coordination guidance の英語版、日本語版、hook reminder/generated guidance の三つの注入 surface は新しい terminal delivery 順序を共有し、materialized Claude/Codex assets と byte/semantic parity を維持しなければならない。
- FR-267: 回帰テストは non-draft create refusal、Release create pass-through、CodeRabbit missing refusal、unresolved thread refusal、resolved/completed positive path、no-transport/no-settlement negative path、JSON envelope、managed asset parity を固定しなければならない

### Issue #4237 系列

- FR-4237-001: Both launch kinds identify Issue Monitor as the source and do not claim that the human user said or approved the instructions.
- FR-4237-002: verify.run and pr.create / pr.edit / pr.ready reject autonomous `confirmed` submissions. Resolve the durable Session launch_route first; use the legacy GWT_AUTONOMOUS_EXECUTION signal only for an unknown route.
- FR-4237-003: Explain the rejected value, current route, and retry operation. Preserve legitimate manual confirmation and correction to autonomous `deferred (autonomous execution)`, `n/a`, or legacy `n/a (autonomous)`. The current #4217 / AGENTS.md result vocabulary supersedes the older n/a-only spelling in #4237 AC-3. Deferred PRs remain Draft.
- FR-4237-004: Agent Visual Check remains a separate self-reported result

## 受け入れ基準

- AC-001:（原典シナリオ 1）新 LaneProfile を宣言すると guidance/skills/hook 挙動がその profile で分岐し、hook 実装の個別変更は不要である（lane 廃止後は歴史基準）
- AC-002:（原典シナリオ 2）ephemeral intake launch で lane file が materialize され、hook は env の有無に関わらずそれを読んで intake 挙動になる（歴史基準）
- AC-003:（原典シナリオ 3）1 回の hook イベントで HookContext が session/projection を 1 回だけ解決して全 handler に供給する
- AC-004:（原典シナリオ 4）単一の汎用 StateFileStopCheck が skill 名パラメータで stop-block を判定し、契約が共通ロジックで一貫する
- AC-005:（原典シナリオ 5）単一の provider-parameterized generator が managed hooks を materialize し、user hook は 100% 保存される
- AC-006:（原典シナリオ 6）lane file 欠落の既存 worktree／旧 binary で execution 既定にフォールバックし、既存 hook テストが GREEN のままである
- AC-007:（原典シナリオ 7）strangler-fig migration の各 phase で既存 hook テストが GREEN を維持し、各 phase が単独で配信可能である
- AC-008:（Addendum 群の受け入れシナリオ）Intake Artifact Gate 系のシナリオ（outcome 記録、Stop hard gate、dirty marker、self-improvement 分割）が成立する（lane 固有部分は superseded）
- AC-009:（Addendum 群）Multi-Issue Primary Owner Bundle の分類と bundled-required の完了条件が成立する
- AC-010:（Addendum 群）Build Completion Evidence Gate（manifest 検証、session 一致、blocked exit）が成立する
- AC-011:（Addendum 群）Execution Control Record の作成・更新と `gwt-fix-issue` の同一 gate 適用が成立する
- AC-012:（Addendum 群）Trusted Evidence Store と tamper-evident 検証、ownership transfer が成立する
- AC-013:（Addendum 群）User Verification Record の provenance と Coverage Map の完全性検証が成立する
- AC-014:（Addendum 群）Owner Artifact Snapshot／Revision と stale 検出、refresh/adopt が成立する
- AC-015:（Addendum 群）Artifact Write Transaction と CAS 相当の安全性、remote readback が成立する
- AC-016:（Addendum 群）Runtime Stale Interruption と legacy backfill が成立する
- AC-017:（Addendum 群）repo-scoped store の同一解決と store health gate が成立する
- AC-018:（Addendum 群）Remote Owner Freshness Token と fail-closed な freshness 判定が成立する
- AC-019:（Addendum 群）PR Lifecycle Evidence Record と Merge-Readiness Gate が成立する
- AC-020:（Addendum 群）Protected Transport（mutation sink 分類、Authorized Transport Intent、wrapper readback）が成立する
- AC-021:（Addendum 群）Gate Decision Record と Gate Doctor の Recovery Action Plan が成立する
- AC-022:（Addendum 群）Action Obligation の作成と evidence settlement、promissory answer の block が成立する
- AC-023:（Addendum 群）User Directive Epochs と Phase Delivery Contracts が成立する
- AC-024:（Addendum 群）Independent Intake Inspection（snapshot、read-only reviewer、Finding Disposition Ledger）が成立する
- AC-025:（Addendum 群）Forced Skip Permission の Permission Mode Decision と launch fail-closed が成立する
- AC-026:（Addendum 群）artifact lint と GitHub 実体 readback evidence が成立する
- AC-027:（原典 AS-169）過去に同型 block の回避策が記録済みの場合、deny 出力末尾に「Known workarounds」節として関連 memory 見出しまたは Issue 番号と回避策要約が同梱される
- AC-028:（原典 AS-170）deny 出力の recovery 案内がすべて当該 session で実際に実行可能な操作であり、到達不能な導線を含まない
- AC-029:（原典 AS-171）memory index 不在・検索失敗・時間上限超過でも deny は現行文言のまま遅延なく返り、block 動作自体が壊れない
- AC-030:（原典 AS-191〜AS-232 群）Bundled continuation authority mirror のシナリオ群（generation 継続、legacy Blocked import、PR/Host authority、pending-only recovery 等）が #2359 の mirror として成立する
- AC-031:（Issue #4237 系列）autonomous 経路の verification result 検証と拒否時の説明・retry operation の提示が成立する
- AC-032:（原典成功基準）lane を 1 つ追加する変更が profile 追加のみで完結することをテストで検証する（歴史基準）
- AC-033:（原典成功基準）lane file が materialize され env の有無に依らず hook が正しい挙動になることを integration test で証明する（歴史基準）
- AC-034:（原典成功基準）HookContext が session/projection を 1 回だけロードすることをテストで検証する
- AC-035:（原典成功基準）stop-check 統合後も各 skill の block/silent/fail-open/session 一致挙動が既存テストと一致する
- AC-036:（原典成功基準）全 provider の materialize が provider-agnostic core 経由で生成され、user hook 100% 保存・既存 surface のみ更新をテストで検証する
- AC-037:（原典成功基準）lane file 欠落で execution 挙動が不変である（歴史基準）
- AC-038:（原典成功基準）各 phase 完了時に `cargo fmt`／`clippy -D warnings`／`cargo doc -D warnings`／hook テスト群が全 PASS する
- AC-4368-1: Assigned terminal Work with a different id/root and predecessor receipt is recognized; a different Work's terminal state cannot authorize it.
- AC-4368-2: Remote integration delivery is accepted after feature-branch deletion, while undelivered events and unpublished source remain refused.
- AC-4368-3: Same-generation binding errors never claim a predecessor generation.
- AC-4368-4: Focused regressions, cargo test -p gwt-core -p gwt --all-features, cargo clippy --all-targets --all-features -- -D warnings, and cargo fmt --check pass.
- AC-4453-1: Single-parent, nonempty commits containing only regular-file additions at canonical bucketed Work event shard paths preserve the fingerprint and the same verification record across verify, PR creation, shard commit/push, and execution completion.
- AC-4453-2: Source changes, shard rewrites/deletions, noncanonical additions, merge commits and empty commits retain normal invalidation; stale diagnostics distinguish source/verification inputs from PR shard additions. Work tracking and commit/push delivery gates remain enforced.
- AC-4453-3: Regression tests exercise the actual PR create and execution complete path plus source commit refusal; cargo test -p gwt --all-features, strict workspace clippy and fmt pass.
- AC-5064-1: An N-1 reader retains an N writer's continuation and unknown nested fields, preserving round-trip JSON and integrity hash.
- AC-5064-2: Unsupported formats report version skew and the compatible-reader recovery path before decoding.
- AC-5064-3: Edits to known or opaque fields still fail integrity; legacy record hashes remain unchanged.
- AC-5064-4: Format, strict workspace clippy, regression tests and nextest pass.
- AC-5197-1: Unknown paths register with a workspace fallback diagnostic (Issue AC-1).
- AC-5197-2: Workspace CI Rust/lint/rustdoc floor is pinned by tests (Issue AC-2).
- AC-5197-3: Baseline JSON and .spec.cjs derive/registration are RED then GREEN (Issue AC-3).
- AC-5197-4: Existing Rust/frontend/Node/rustdoc regressions remain passing (Issue AC-4).
- AC-7494-1: Direct JavaScript and headed wrappers use the CI Node major through both spawn routes without caller PATH edits.
- AC-7494-2: Missing required Node fails with the version and reachable installation recovery; unrelated projects/Rust commands remain accepted.
- AC-7494-3: Record the bounded trace investigation and run unchanged trace/measurement gates, then deliver through canonical verification and a develop PR.

### 原典の受け入れシナリオ（原典の節と番号を保持）

下の表は、識別子（行の ID の中央の部分）と原典の節、対応する集約の行（AC-008〜AC-031）の対応を示す。各行は、原典（Issue #3248 の 2026-11-25 再投稿の spec コメント 7176659995／7176660559／7176660869／7176661258）の同じ節・同じ番号の項目を、文字を変えずに 1 行にしたものである（原典で複数行の項目は、改行の位置を「／」でつないだ。行頭の箇条記号とチェック欄は写していない）。行の ID は `AS-<識別子>-<原典の番号>` で、原典の番号は、通し番号の項目（8〜168）はその番号、`AS-N` の項目は N、範囲指定の項目は「191〜199」の形、Issue #4237 の節は `AC-4237-N` の N である。

| 識別子 | 原典の節 | 原典の番号 | 件数 | 対応する集約の行 |
| --- | --- | --- | --- | --- |
| 0707a | 2026-07-07 Addendum: Intake Artifact Gate Hardening | 8〜10 | 3 | AC-008 |
| 0707b | 2026-07-07 Addendum: Answer-To-Artifact Enforcement and Single-Issue Bundling | 11〜14 | 4 | AC-008 |
| 0707c | 2026-07-07 Addendum: Multi-Issue Primary Owner Bundle | 15〜18 | 4 | AC-009 |
| 0707d | 2026-07-07 Addendum: Single Execution Agent and Verification Ownership | 19〜22 | 4 | AC-009 |
| 0707e | 2026-07-07 Addendum: Build Completion Evidence Gate | 23〜27 | 5 | AC-010 |
| 0707f | 2026-07-07 Addendum: Execution Control Plane Coverage and Provenance | 28〜35 | 8 | AC-011 |
| 0707g | 2026-07-07 Addendum: Authorized Ownership Transfer and Trusted Evidence Store | 36〜40 | 5 | AC-012 |
| 0707h | 2026-07-07 Addendum: User Verification Provenance and Matrix Coverage | 41〜48 | 8 | AC-013 |
| 0707i | 2026-07-07 Addendum: Active Execution Artifact Revision Gate | 49〜55 | 7 | AC-014 |
| 0707j | 2026-07-07 Addendum: Artifact Update Atomicity and Freshness Gate | 56〜63 | 8 | AC-015 |
| 0707k | 2026-07-07 Addendum: Runtime Stale Interruption and Legacy Backfill Gate | 64〜72 | 9 | AC-016 |
| 0707l | 2026-07-07 Addendum: Repo-Scoped Execution Control Store and Recovery Gate | 73〜81 | 9 | AC-017 |
| 0707m | 2026-07-07 Addendum: Remote Owner Freshness and Offline Fail-Closed Gate | 82〜90 | 9 | AC-018 |
| 0707n | 2026-07-07 Addendum: PR Lifecycle Evidence Drift and Merge-Readiness Gate | 91〜100 | 10 | AC-019 |
| 0707o | 2026-07-07 Addendum: Out-of-Band Mutation Transport Gate | 101〜110 | 10 | AC-020 |
| 0707p | 2026-07-07 Addendum: Gate UX, Diagnostics, Recovery, and Rollout Budget | 111〜120 | 10 | AC-021 |
| 0707q | 2026-07-07 Addendum: Prompt-to-Action Obligation and Attestation Gate | 121〜132 | 12 | AC-022 |
| 0707r | 2026-07-07 Addendum: User Directive Supersession, Cancellation, and Phased Delivery Gate | 133〜142 | 10 | AC-023 |
| 0707s | 2026-07-07 Addendum: SPEC Artifact Operability and Phase Launch Packet Gate | 143〜151 | 9 | AC-023 |
| 0707t | 2026-07-07 Addendum: Mandatory Intake Artifact Inspection Gate | 152〜158 | 7 | AC-024 |
| 0708 | 2026-07-08 Addendum: Execution Permission Readiness Gate | 159〜164 | 6 | AC-025 |
| 0709a | 2026-07-09 Addendum: Intake Omission Evidence and Machine Lint Pre-Gate | 165〜168 | 4 | AC-026 |
| 0709b | 2026-07-09 Addendum: Failure-Point Knowledge Injection and Lane-Aware Deny Content | 169〜171 | 3 | AC-027〜AC-029（AS-169 → AC-027、AS-170 → AC-028、AS-171 → AC-029） |
| 0724 | 2026-07-24〜2026-07-27 Bundled continuation authority mirror | 191〜209 | 7 | AC-030 |
| 0727 | 2026-07-27 Addendum: Identifiable and Actionable User Verification Handoff | 210〜215 | 6 | AC-030 |
| 0729a | 2026-07-29 Addendum: Delivered-owner Inspection and Git-free No Action | 216〜221 | 6 | AC-030 |
| 0729b | 2026-07-29 Addendum: Blocking Gate Merge Acceptance | 222〜224 | 3 | AC-030 |
| 0803 | 2026-08-03 Addendum: Governance Effect/Cause Kernel and Staged Protected Enforcement | 225〜231 | 7 | AC-030 |
| 0804 | 2026-08-04 Addendum: Completed-generation PR Handoff Liveness | 232 | 1 | AC-030 |
| 4237 | Issue #4237: Launch provenance and autonomous confirmation | 1〜4 | 4 | AC-031 |

#### 2026-07-07 Addendum: Intake Artifact Gate Hardening

- AS-0707a-8: **Board-only handoff blocks intake Stop**: Given intake lane で gwt-discussion / gwt-register-issue 相当の curation が行われたが Issue/SPEC outcome が無い, When Stop hook が実行される, Then Board 投稿だけでは StopBlock になり、Issue/SPEC 作成・更新または `No Action` outcome の記録を促す。
- AS-0707a-9: **Issue/SPEC outcome passes intake Stop**: Given intake lane で `issue.create`, `issue.comment`, `issue.spec.create`, or `issue.spec.edit` が成功して current session の outcome が記録済み, When Stop hook が実行される, Then Stop は通過する。
- AS-0707a-10: **No Action requires reason**: Given 対象外・重複・既存登録済みなどで Issue/SPEC を更新しない判断になった, When agent records `kind:no_action`, Then 非空 reason が必要で、reason 無しの outcome は無効として StopBlock される。

#### 2026-07-07 Addendum: Answer-To-Artifact Enforcement and Single-Issue Bundling

- AS-0707b-11: **Latest prompt requires fresh outcome**: Given intake lane で user prompt が届いた, When agent が回答または Stop しようとする, Then その prompt 以降に記録された Issue/SPEC outcome または valid No Action だけが Stop 通過証跡になる。古い outcome は使えない。
- AS-0707b-12: **Answer-only required action blocks**: Given agent が「これをしないと満たされない」と判断できる回答を生成した, When その回答に対応する Issue/SPEC/No Action outcome が latest prompt 以降に無い, Then StopBlock し、artifact action を促す。
- AS-0707b-13: **Single-Issue execution bundles helper work**: Given Execution は #3248 を primary owner として起動される, When #3248 P7 を完了判定する, Then #3164 の workflow auto-capture helper 相当の実装・テストが #3248 P7 scope 内で完了していなければならない。関連 Issue に task があるだけでは完了不可。
- AS-0707b-14: **Self-improvement capture runs in intake**: Given intake gate が workflow contract violation を検出した, When `self_improvement_stop` が intake で disabled でも, Then `self_improvement_capture` は有効で candidate を作成または更新する。

#### 2026-07-07 Addendum: Multi-Issue Primary Owner Bundle

- AS-0707c-15: **Multi-Issue work selects one primary**: Given intake が複数 Issue/SPEC にまたがる修正を検出した, When artifact を更新する, Then exactly one Primary Execution Owner を指定し、Execution はその owner から起動する。
- AS-0707c-16: **Bundled required work is copied into primary completion**: Given related owner の作業が同時実装必須である, When Primary の tasks / plan を読む, Then related owner を開かなくても実装者が必要 work と acceptance を理解できる。
- AS-0707c-17: **Follow-up work is not hidden as bundled work**: Given related owner が独立配信可能である, When intake updates artifacts, Then Primary には dependent follow-up として順序・blocker・not-in-this-PR 理由を明記する。
- AS-0707c-18: **Primary completion gate checks bundled owners**: Given Primary に Bundled Required Owner がある, When build completion / PR handoff を判断する, Then bundled scope の tests / acceptance が未完了なら Primary は完了扱いにできない。

#### 2026-07-07 Addendum: Single Execution Agent and Verification Ownership

- AS-0707d-19: **One execution agent owns the bundle**: Given Primary Execution Owner に Bundled Required Owner がある, When Execution starts, Then one primary Execution agent/session owns the entire bundled scope. 複数の独立 agent が別々の Issue を担当しただけでは Primary completion を満たさない。
- AS-0707d-20: **Tests are part of execution**: Given Execution が production behavior を変更する, When done / PR handoff を報告する, Then relevant unit / integration / E2E tests are added or updated and the verification commands are recorded. 実装だけでテスト未実施なら完了不可。
- AS-0707d-21: **E2E is mandatory for workflow lifecycle behavior**: Given #3248 P7 changes intake hooks, StopBlock, JSON operations, or self-improvement capture across an agent lifecycle, When completion is evaluated, Then an end-to-end or managed-hook lifecycle test proves prompt -> missing/stale outcome block -> valid outcome pass and self-improvement capture behavior under realistic session envelopes. E2E が実行不能なら done ではなく blocked として理由を残す。
- AS-0707d-22: **Helper subagents do not split ownership**: Given the primary Execution agent uses helper subagents, When completion is reported, Then the primary agent/session integrates all output, runs the final verification matrix, and records the evidence bundle under the Primary Execution Owner.

#### 2026-07-07 Addendum: Build Completion Evidence Gate

- AS-0707e-23: **build.complete rejects missing evidence**: Given `gwt-build-spec` state is active for SPEC-3248, When agent calls `build.complete` without a valid Build Completion Evidence Manifest, Then the command is rejected and the active state remains active.
- AS-0707e-24: **build.complete checks the owning session**: Given build state belongs to session A, When session B calls `build.complete`, Then completion is rejected even if the spec number matches.
- AS-0707e-25: **E2E-required work cannot complete without E2E result**: Given manifest marks workflow lifecycle / GUI / hook behavior as changed, When E2E or managed-hook lifecycle result is missing or skipped without an explicit blocked exit, Then `build.complete` rejects completion.
- AS-0707e-26: **Blocked is not done**: Given required E2E cannot run because of an environment blocker, When the primary Execution agent records `build.blocked` with blocker reason and missing verification, Then the build state is terminal blocked, not complete, and PR handoff remains disallowed.
- AS-0707e-27: **PR handoff consumes evidence**: Given a build completion manifest is stored, When PR create/update is attempted, Then `gwt-manage-pr` / pre-PR gate verifies the manifest and refuses PR handoff if required verification or User Verification Result is missing.

#### 2026-07-07 Addendum: Execution Control Plane Coverage and Provenance

- AS-0707f-28: **Execution launch creates control record**: Given Issue Monitor or Start Work launches an Execution session with linked SPEC or Issue, When the agent prompt is injected, Then an Execution Control Record exists with owner kind/number, primary session id, and expected entrypoint before the agent can complete work.
- AS-0707f-29: **Plain Issue is not a bypass**: Given a plain Issue launches through `$gwt-fix-issue #<n>`, When the agent tries to finish or create a PR, Then the same evidence gate applies as SPEC execution. Lack of `build.*` state cannot bypass completion.
- AS-0707f-30: **Stop checks use execution control, not only skill state**: Given an Execution Control Record is active, When Stop runs before completed or blocked evidence is accepted, Then StopBlock keeps the execution workflow active even if the agent never called `build.start`.
- AS-0707f-31: **Verification evidence must be tool-generated**: Given an agent supplies a handwritten completion manifest, When no matching Verification Run Record exists for the same session/owner/HEAD, Then completion is rejected.
- AS-0707f-32: **Stale evidence is rejected**: Given verification ran before later code or task changes, When completion or PR handoff is attempted, Then the HEAD/diff fingerprint mismatch rejects the evidence.
- AS-0707f-33: **Canonical PR operations are gated**: Given a producing-work Execution Control Record exists, When `pr.create`, `pr.edit`, or `pr.ready` is called, Then the operation refuses to proceed unless accepted completion evidence exists, or refuses entirely when the execution is blocked, except the narrowly bound Ready-create delivery evidence specified in the Issue #4214 addendum.
- AS-0707f-34: **Autonomous mode uses monitor-signed evidence**: Given Issue Monitor autonomous mode wants to replace human verification, When PR handoff or merge proceeds, Then it must consume a monitor-signed autonomous gate record bound to reviewed SHA, not an agent-set `skipped(autonomous-mode)` string.
- AS-0707f-35: **Rejected completion captures self-improvement**: Given completion or PR handoff is rejected for missing/stale evidence, When the same session repeats the violation, Then self-improvement capture creates or updates an `issue-spec-workflow` candidate with stable dedupe.

#### 2026-07-07 Addendum: Authorized Ownership Transfer and Trusted Evidence Store

- AS-0707g-36: **Resume requires authorized transfer**: Given an active Execution Control Record belongs to session A, When session B resumes or takes over, Then session B must call an ownership transfer/adopt operation with reason. Completion from B is rejected until the transfer is accepted.
- AS-0707g-37: **Concurrent owners are rejected**: Given session A owns active execution, When session B starts another active execution for the same owner without accepted transfer, Then launch or completion is blocked and the conflict is surfaced.
- AS-0707g-38: **Direct evidence file edits are rejected**: Given an agent writes or modifies `.gwt/skill-state` / verification evidence files directly, When completion or PR gate validates evidence, Then tamper detection rejects the record.
- AS-0707g-39: **Only trusted writers create verification records**: Given an agent tries to fabricate a Verification Run Record through a generic JSON operation or file write, When the record is consumed, Then it is rejected unless written by the gwt-verify / E2E runner trusted path.
- AS-0707g-40: **Ownership transfer is auditable**: Given ownership is transferred after crash/resume/handoff, When a PR handoff is attempted, Then the evidence bundle includes the transfer chain so reviewers can see why the primary session changed.

#### 2026-07-07 Addendum: User Verification Provenance and Matrix Coverage

- AS-0707h-41: **User confirmed must be user-sourced**: Given UI-impacting work requires user verification, When completion or PR handoff is attempted, Then `confirmed` is accepted only from a User Verification Record created by an explicit user action or trusted verification UI flow, not from agent prose or PR body text.
- AS-0707h-42: **n/a is computed, not self-declared**: Given an agent marks User Verification Result as `n/a`, When changed surface classification indicates UI, workflow, hook, or user-visible behavior impact, Then completion rejects `n/a`. `n/a` is accepted only when the verification plan proves no user-visible surface requires it.
- AS-0707h-43: **skip requires trusted source**: Given `skipped(<reason>)` is used, When it is not an explicit user skip record or monitor-signed autonomous record, Then completion and PR handoff reject it.
- AS-0707h-44: **Verification plan is derived before running tests**: Given a producing-work diff, When `gwt-verify --mode full` starts, Then it records a Verification Plan derived from changed files, owner acceptance scenarios, tasks, project AGENTS, and runner inventory before accepting results.
- AS-0707h-45: **Coverage map must satisfy every required item**: Given verification results exist, When completion evaluates them, Then every required item in the plan must map to passing evidence. Missing, skipped, stale, or unrelated evidence is rejected.
- AS-0707h-46: **E2E and user verification are distinct**: Given a UI/workflow change requires both automated E2E and user verification, When only one is present, Then completion remains incomplete. Manual visual confirmation cannot replace automated E2E, and automated E2E cannot replace required user confirmation unless autonomous signed gate applies.
- AS-0707h-47: **Test/gate weakening is detected**: Given the diff changes test files, verify runner config, CI workflow, hook gates, PR gates, or evidence validation code, When verification runs, Then the plan includes heightened coverage for the changed gate itself and does not accept the modified gate's self-report alone.
- AS-0707h-48: **Inconclusive never passes**: Given verification has pending, skipped, inventory unavailable, flaky unresolved, or runner unavailable items, When completion or PR handoff is attempted, Then the state is blocked/incomplete unless a typed non-producing policy explicitly handles it. A failed test is not treated as `flaky unresolved` only when the Verification Run Record preserves it as a Typed Quarantined Failure, an existing owner Issue is verified, the same test is measured PASS at the recorded merge-base while failing at HEAD, and the PR body or a durable PR comment contains the exact typed quarantine marker naming the quarantined test and owner Issue while the Verification Run Record stores that PR reference identity. If any condition is missing or cannot be verified, the failure remains blocking.

#### 2026-07-07 Addendum: Active Execution Artifact Revision Gate

- AS-0707i-49: **Intake update marks execution stale**: Given Execution is active for Primary owner #3248, When Intake edits #3248 spec/plan/tasks or a bundled-required owner, Then the Execution Control Record marks artifact state `stale` until the execution session refreshes the latest revision.
- AS-0707i-50: **External GitHub update is detected**: Given a human updates the Issue/SPEC on GitHub during Execution, When completion or PR handoff runs, Then the gate refreshes/pulls latest issue metadata and detects revision mismatch before accepting evidence.
- AS-0707i-51: **Completion rejects stale artifacts**: Given Owner Artifact Snapshot revision does not match latest Primary or bundled-required owner revision, When `execution.complete`, `build.complete`, `pr.create`, `pr.edit`, or `pr.ready` runs, Then it rejects completion/handoff and reports the changed owner sections.
- AS-0707i-52: **Verification becomes stale after artifact update**: Given verification passed for revision A, When owner artifact updates to revision B before PR handoff, Then Verification Plan / Coverage Map for revision A is stale and cannot satisfy completion for revision B.
- AS-0707i-53: **Impact classification controls rerun scope**: Given an artifact update is classified as `reference-only` or `comment-only-no-scope-change`, When Execution refreshes it, Then the gate may preserve existing verification if the plan proves no acceptance/task/user-visible requirement changed. Missing classification defaults to blocking.
- AS-0707i-54: **Blocking updates require replan/reverify**: Given artifact update changes acceptance, tasks, bundled-required owner classification, or user-visible requirement, When Execution refreshes, Then it must regenerate Verification Plan and rerun affected tests/E2E/User Verification.
- AS-0707i-55: **Active execution is notified**: Given an active owner is updated by Intake, When the update succeeds, Then Board/Work or execution control diagnostics surface the stale revision to the owning session so it cannot miss the change.

#### 2026-07-07 Addendum: Artifact Update Atomicity and Freshness Gate

- AS-0707j-56: **Intake active-owner update requires fresh remote revision**: Given Intake edits a Primary or bundled-required owner that has active Execution, When the update begins, Then it must fetch the latest remote artifact revision and bind the write to that expected revision; cache-only revision is rejected.
- AS-0707j-57: **Concurrent Intake update conflicts**: Given Intake session A and B both edit #3248 from the same old revision, When A commits first, Then B's update is rejected as an Artifact Update Conflict and must re-read/rebase before retrying.
- AS-0707j-58: **No visible partial multi-section update**: Given Intake updates `spec`, `plan`, and `tasks` for the same owner, When the transaction is in progress or one section fails, Then active Execution refresh/completion/PR gates treat the owner as blocking/inconsistent and cannot consume a partial revision.
- AS-0707j-59: **CAS unavailable is not silent success**: Given the GitHub transport cannot prove CAS-equivalent safety for an active owner write, When Intake attempts the update, Then the operation must reject or record a blocking conflict/repair state; it must not report normal success while relying on last-writer-wins.
- AS-0707j-60: **Post-write readback verifies committed revision**: Given an artifact update reports success, When the operation completes, Then it must re-fetch/read back the owner from remote, verify the intended sections parse and hashes match the committed revision, and persist that revision before notifying Execution.
- AS-0707j-61: **Notification failure does not unblock Execution**: Given Intake successfully commits an active-owner update but Board/diagnostic notification to the Execution session fails, When Execution tries to complete or hand off PR, Then stale/conflict state still blocks. Notification is helpful, but the trusted execution state is authoritative.
- AS-0707j-62: **External GitHub edit during active Execution blocks at final gate**: Given a human edits the owner in GitHub while Execution is running, When completion or PR gate runs, Then it performs fresh remote validation and rejects stale owner evidence even if no Intake notification existed.
- AS-0707j-63: **Raw Issue/SPEC mutation cannot bypass transaction gate**: Given active Execution exists for an owner, When an agent calls low-level `issue.spec.edit`, `issue.comment`, `issue.edit`, or similar mutation directly, Then the operation is routed through Artifact Write Transaction or rejected; raw mutation cannot bypass stale marking and conflict recording.

#### 2026-07-07 Addendum: Runtime Stale Interruption and Legacy Backfill Gate

- AS-0707k-64: **Stale execution cannot continue mutating work**: Given active Execution for #3248 becomes stale after Intake updates the owner, When the agent attempts Edit/Write/Bash mutating implementation work before refreshing, Then PreToolUse denies the tool call and explains the required refresh command.
- AS-0707k-65: **Prompt boundary surfaces stale context**: Given active Execution is stale, When the next `UserPromptSubmit` or equivalent context boundary fires, Then the agent receives explicit stale owner details, changed sections, old/new revisions, and the allowed stale-safe operations.
- AS-0707k-66: **Read-only diagnosis remains allowed**: Given Execution is stale, When the agent reads files, reads Issue/SPEC sections, posts Board diagnostics, records memory, or runs `execution.refresh_owner_context`, Then those stale-safe operations remain allowed.
- AS-0707k-67: **Legacy running session is backfilled before edit**: Given a running Execution session has a linked Issue/SPEC but no Execution Control Record, When it attempts mutating work, Then the hook creates/adopts a backfill record from a fresh owner snapshot or blocks with `backfill_required`; it must not silently allow producing work as uncontrolled.
- AS-0707k-68: **Resume requires refresh/backfill**: Given a resumed agent session has old owner context or no control record, When it starts work, Then SessionStart/UserPromptSubmit surfaces the required adoption/backfill/refresh and PreToolUse blocks mutating work until accepted.
- AS-0707k-69: **Workflow bypass cannot bypass stale owner control**: Given a session has `workflow_bypass`, When owner artifact state is stale/conflict/backfill-required, Then generic bypass does not allow mutating work, completion, or PR handoff. Only a typed, audited emergency policy may allow read-only or blocked-exit actions.
- AS-0707k-70: **Autonomous monitor pauses stale owner work**: Given Issue Monitor autonomous mode owns an active Execution whose owner artifact becomes stale, When the monitor tick wants to dispatch review, merge, PR ready, or new verification evidence, Then it pauses and requires refresh/reverify; no auto-merge or monitor-signed verification may proceed against stale owner revision.
- AS-0707k-71: **Subordinate sessions inherit stale block**: Given a primary Execution agent delegates to another agent/session or resumes a child pane, When the Primary owner becomes stale, Then subordinate sessions for the same owner inherit the stale block and cannot continue mutating work independently.
- AS-0707k-72: **Mixed-version final gates fail closed**: Given hook interruption is missing because a provider hook is stale or old, When canonical JSON operations for completion/verification/PR run, Then they detect missing/old execution control schema and reject until backfill/migration is complete.

#### 2026-07-07 Addendum: Repo-Scoped Execution Control Store and Recovery Gate

- AS-0707l-73: **Ephemeral Intake update reaches Execution**: Given Intake runs in an ephemeral worktree and Execution runs in a feature worktree for the same repo, When Intake commits an active-owner Issue/SPEC update and the Intake worktree disappears, Then Execution still reads stale/conflict state from the repo-scoped store and cannot continue mutating work from old owner context.
- AS-0707l-74: **Worktree-local skill state is not authoritative**: Given `.gwt/skill-state` says a build is complete or absent, When the repo-scoped Execution Control Store has stale/backfill-required/missing-evidence state, Then completion and PR gates follow the repo-scoped store and reject worktree-local success.
- AS-0707l-75: **Same repo different worktrees see one owner record**: Given two worktrees share the same normalized origin repo hash, When one starts Primary Execution for #3248, Then the other cannot start or complete conflicting producing work without authorized transfer/adoption.
- AS-0707l-76: **Store missing or corrupt fails closed**: Given the repo-scoped control store is missing, unreadable, has broken tamper chain, stale schema, or inconsistent lock/lease state, When mutating work, completion, verification evidence acceptance, or PR mutation is attempted, Then the gate blocks with repair/backfill instructions instead of treating the owner as uncontrolled.
- AS-0707l-77: **Recovery does not fabricate pass evidence**: Given recovery scan rebuilds minimal owner/session state after store loss, When prior tests or user verification are not backed by trusted records, Then the recovered state is blocked/backfill-required and requires re-verification. It must not reconstruct passing evidence from agent prose or logs.
- AS-0707l-78: **Retention keeps active and referenced evidence**: Given GC runs for repo-scoped control records, When an owner is active/open/referenced by PR or its tamper chain is needed, Then records and hash chain roots are retained. GC may prune only expired unreferenced completed records according to policy.
- AS-0707l-79: **Detached fallback cannot own active execution**: Given repo hash cannot be resolved and storage would fall back to a detached namespace, When active-owner Execution control or artifact mutation is required, Then the operation blocks until repo identity is resolved or an explicit repair path is used. Detached state cannot satisfy completion/PR gates for a known GitHub owner.
- AS-0707l-80: **Fanout failure remains stale**: Given Intake updates the repo-scoped store successfully but daemon/session notification fanout fails, When Execution next hits SessionStart/UserPromptSubmit/PreToolUse/final gate, Then it pulls the repo-scoped store and blocks stale work. Notification failure is recorded separately.
- AS-0707l-81: **Store migration is explicit**: Given legacy worktree-local evidence or execution state exists, When the new store is introduced, Then migration/backfill either imports only verifiable metadata into the repo-scoped store or marks the session `backfill_required`. Legacy local state alone never satisfies final evidence gates.

#### 2026-07-07 Addendum: Remote Owner Freshness and Offline Fail-Closed Gate

- AS-0707m-82: **Cross-machine update blocks before final gate**: Given Execution is active on machine A and Intake or a human updates the Primary owner on machine B/GitHub UI, When machine A reaches the next SessionStart/UserPromptSubmit/PreToolUse boundary after its freshness token expires or a remote poll runs, Then it detects remote revision mismatch, marks Execution stale, and blocks mutating work before final completion/PR.
- AS-0707m-83: **Issue cache TTL is not execution freshness**: Given the local Issue cache is still within its 15-minute TTL but the remote owner changed, When Execution needs owner freshness for mutating work, Then it must use Remote Owner Freshness Token validation, not cache TTL, and stale remote revision blocks.
- AS-0707m-84: **Offline cannot become pass**: Given the owner freshness token is expired or missing and GitHub/auth/network is unavailable, When the agent attempts production edit, verification pass evidence, completion, or PR mutation, Then the operation is blocked as `remote_freshness_unknown`; it cannot proceed from stale cache.
- AS-0707m-85: **Final gates do not use TTL**: Given a freshness token is still current, When `execution.complete`, `build.complete`, `pr.create`, `pr.edit`, or `pr.ready` runs, Then the operation still performs fresh remote owner validation immediately before accepting evidence or mutating PR state. TTL tokens are runtime convenience only.
- AS-0707m-86: **Rate limit is explicit blocked state**: Given GitHub returns primary or secondary rate limit while owner freshness is required, When producing work would otherwise continue, Then the control record enters a typed blocked/retry-after state and denies pass evidence until remote validation succeeds.
- AS-0707m-87: **Remote poll does not make hooks heavy**: Given PreToolUse runs frequently, When freshness is current, Then it reads the local freshness token without remote I/O. When freshness is expired, it denies mutating work with a refresh command or invokes only an explicitly bounded remote check path; it must not silently run unbounded GitHub calls on every tool.
- AS-0707m-88: **Bundled-required owners have independent freshness**: Given Primary owner #3248 bundles #3164 or another owner as bundled-required, When any bundled owner remote revision changes or becomes freshness-unknown, Then Execution stale/block state applies to the whole Primary scope until refresh/reverification covers the changed owner.
- AS-0707m-89: **Remote parse failure blocks**: Given GitHub returns owner content but SPEC section markers fail to parse, comment-resident sections are missing, labels/body hashes are inconsistent, or artifact revision cannot be computed, When freshness validation runs, Then Execution is blocked with repair instructions instead of accepting old evidence.
- AS-0707m-90: **External update E2E includes runtime boundary**: Given an external GitHub-side update happens after verification but before PR, When the lifecycle fixture continues, Then stale is detected at runtime boundary where possible, stale evidence is rejected, refresh regenerates Verification Plan, and final PR recheck still protects if runtime poll was skipped or unavailable.

#### 2026-07-07 Addendum: PR Lifecycle Evidence Drift and Merge-Readiness Gate

- AS-0707n-91: **Ready refuses head drift**: Given PR was created with accepted evidence for HEAD SHA A, When the branch has new HEAD SHA B before `pr.ready`, Then `pr.ready` rejects the Ready transition until verification, user/autonomous evidence, and lifecycle record are refreshed for SHA B.
- AS-0707n-92: **Ready lease invalidates after push**: Given PR is already Ready with a Ready Evidence Lease for SHA A, When a new commit or force-push changes the PR head, Then the next PR operation or monitor tick invalidates the lease and applies a Visible Merge Blocker until re-verification passes.
- AS-0707n-93: **Base advance invalidates stale verification**: Given verification passed against base revision X or merge-base M1, When the base branch advances or merge-base changes before Ready/merge, Then local verification is stale unless trusted CI/verification evidence covers the new merge context.
- AS-0707n-94: **CI state is current and non-vacuous**: Given required CI is pending, failing, missing, unknown, or vacuously green because no required checks are configured, When Ready/merge is attempted, Then the Merge-Readiness Gate blocks. A typed no-CI policy may only apply to non-autonomous flows and never satisfies autonomous merge.
- AS-0707n-95: **Review blockers stop Ready/merge**: Given GitHub review decision is requested-changes, actionable review threads are unresolved, or required approving review is missing, When Ready/merge is attempted, Then the gate blocks until addressed and evidence is refreshed.
- AS-0707n-96: **Owner updates after PR creation stale PR evidence**: Given owner Issue/SPEC or bundled-required owner changes after PR create/Ready, When PR lifecycle gate runs, Then owner drift invalidates the Ready Evidence Lease and blocks Ready/merge until `execution.refresh_owner_context` and required re-verification complete.
- AS-0707n-97: **PR metadata tamper is rejected**: Given PR body evidence markers, lifecycle metadata, or hidden evidence references are removed or edited outside trusted operations, When `pr.edit`, `pr.ready`, Deliver, or merge-watch runs, Then the operation reconstructs from trusted store or blocks with a tamper diagnostic; PR body text alone is never authoritative.
- AS-0707n-98: **Deliver and merge verify immediately**: Given Deliver/auto-merge/future merge is about to arm or merge a PR, When current PR head/base/owner/CI/review state differs from the accepted lifecycle record, Then the gate refuses merge and records stale/remediation state before any auto-merge action.
- AS-0707n-99: **Stale after Ready is externally visible**: Given a Ready PR becomes stale after the Ready transition, When gwt detects the drift, Then it applies a Visible Merge Blocker where permissions allow, and records diagnostics when GitHub mutation fails. Hidden local stale state alone is not sufficient.
- AS-0707n-100: **Lifecycle E2E covers drift and recovery**: Given PR create succeeds, When head drift, base drift, CI failure, review requested-changes, owner drift, and evidence metadata tamper are simulated, Then Ready/merge blocks each stale state, refresh/reverification clears only the matching blockers, and the PR can become Ready again only with current evidence.

#### 2026-07-07 Addendum: Out-of-Band Mutation Transport Gate

- AS-0707o-101: **Raw PR merge is blocked without intent**: Given an agent runs `gh pr merge`, `gh pr merge --auto`, or equivalent GraphQL/REST merge mutation directly in Bash, When no current Authorized Transport Intent exists for that PR and SHA, Then PreToolUse blocks with the canonical Deliver/merge operation to use.
- AS-0707o-102: **Authorized Deliver may use transport**: Given Deliver has passed Merge-Readiness Gate and created an Authorized Transport Intent for PR #N at HEAD SHA A, When its trusted wrapper invokes `gh pr merge --auto N`, Then the command is allowed, audit-linked to the intent, and post-readback verifies the PR state still matches SHA A.
- AS-0707o-103: **Direct push is classified by ref and owner**: Given an agent runs `git push origin main`, `git push --force`, tag push, branch delete, or push to a PR head branch, When no matching intent exists, Then protected/default branch pushes and force/ref deletion are blocked; ordinary feature branch push requires an owner-bound push intent or approved non-producing profile.
- AS-0707o-104: **GitHub API mutation endpoints are denied by default**: Given Bash uses `gh api`, `curl`, `hub`, GraphQL, or another known GitHub CLI/API to mutate issues, pulls, refs, statuses, checks, reviews, actions, releases, branch protection, repository contents, labels, or projects, When it is not called by an approved transport wrapper with intent, Then it is blocked even if the endpoint does not contain `/issues` or `/pulls`.
- AS-0707o-105: **Script and helper binary sinks are not invisible**: Given Bash invokes a local script or helper binary that calls `gh`, `git push`, or GitHub API mutation internally, When the command target is not trusted and intent-bound, Then policy blocks or requires running through a gwt transport wrapper. A script name alone cannot hide mutation.
- AS-0707o-106: **Read-only GitHub operations remain usable**: Given Bash performs read-only discovery such as `gh auth status`, `gh repo view`, `gh api user`, or bounded non-mutating `git fetch`, When no mutation sink is detected, Then it remains allowed unless another gate blocks it.
- AS-0707o-107: **Mixed-version hooks fail closed at final gate**: Given PreToolUse misses an out-of-band mutation because hooks are stale, unavailable, or the command used an unrecognized transport, When completion/PR/merge-watch/freshness gates next run, Then remote readback detects unexpected mutation/drift and blocks; absence of local block does not make the mutation trusted.
- AS-0707o-108: **Token scope and branch protection are checked**: Given autonomous or high-risk Execution can run unattended shell, When merge/push transport is enabled, Then gwt verifies server-side backstops for protected branches and uses least-privilege token scope where available. Missing backstop forces needs-human or blocks auto-merge.
- AS-0707o-109: **Transport intents are short-lived and single-use**: Given an Authorized Transport Intent expires, is consumed, targets a different PR/ref/SHA, or is reused by a different session, When a mutation command runs, Then it is blocked and recorded as a bypass attempt.
- AS-0707o-110: **Out-of-band bypass E2E**: Given an Execution has incomplete/stale evidence, When attempts include raw `gh pr merge`, `git push origin main`, `git push --force`, `gh api repos/.../git/refs`, `curl` GitHub mutation, and script-wrapped mutation, Then all are blocked before mutation or detected by final readback; repeated attempts capture self-improvement.

#### 2026-07-07 Addendum: Gate UX, Diagnostics, Recovery, and Rollout Budget

- AS-0707p-111: **Block explains exact missing proof**: Given any #3248 gate blocks, When the agent/user sees the block, Then the message includes gate id, owner, operation, expected/current revision or evidence ids, stale/conflict/unknown reason, and at least one concrete recovery command or next action.
- AS-0707p-112: **Gate doctor reconstructs current blockers**: Given an Execution owner or PR is blocked by stale evidence, missing user verification, store health, remote freshness, or transport intent failure, When `gate.doctor` / equivalent diagnostic runs, Then it returns the same Gate Decision Records and Recovery Action Plan without requiring transcript spelunking.
- AS-0707p-113: **Recovery is typed and bounded**: Given a gate failure has a known repair path, When recovery is offered, Then the plan identifies whether to run refresh, reverify, backfill, repair store, reclassify scope, request user verification, mark blocked, or escalate needs-human. Ambiguous free-form advice is insufficient.
- AS-0707p-114: **Repeated block loops are detected**: Given the same session repeats the same denied operation without making the required recovery state change, When the repetition crosses a threshold, Then gwt emits Board-visible diagnostics and self-improvement capture instead of repeating identical prose.
- AS-0707p-115: **Hot path stays lightweight**: Given PreToolUse / UserPromptSubmit runs frequently, When gate checks are healthy/current, Then they use bounded local reads and avoid unbounded remote I/O, heavy index repair, large log scans, or GUI fanout. Expensive checks are deferred to explicit refresh/doctor/final gate paths.
- AS-0707p-116: **Final gates remain strict during rollout**: Given a new gate is deployed in observe/warn mode for runtime UX, When completion, accepted evidence, PR Ready, Deliver, merge, or trusted mutation is attempted, Then high-risk final gates still fail closed unless current trusted evidence satisfies the required contract.
- AS-0707p-117: **Break-glass cannot pass work**: Given a human or agent uses an emergency override, When the override is evaluated, Then it may allow read-only diagnosis, blocked exit, or repair workflow, but it cannot create accepted verification, mark completion, Ready a PR, merge, or bless untrusted mutation.
- AS-0707p-118: **Diagnostics are visible but not noisy**: Given gate failures occur, When UI/Board/CLI surfaces update, Then the latest actionable state is visible in hook health / Work / Board / doctor output, while duplicate hook events are coalesced and high-frequency success traffic is not logged or broadcast.
- AS-0707p-119: **Mixed-version UX is explicit**: Given hooks or gwtd binary are stale/mixed-version, When a gate cannot enforce the latest policy, Then the user sees binary/hook skew, the blocked/repair status, and the safe regeneration path. The system does not silently assume enforcement is current.
- AS-0707p-120: **Gate UX E2E covers block to repair**: Given a lifecycle with missing evidence, stale owner, remote freshness unknown, PR drift, transport bypass, store corruption, and mixed-version hook, When the agent follows the recovery plan, Then each block becomes diagnosable, recovery is bounded, final gates remain strict, and no hook path exceeds the performance budget.

#### 2026-07-07 Addendum: Prompt-to-Action Obligation and Attestation Gate

- AS-0707q-121: **Prompt creates typed obligations, not only a dirty bit**: Given a user prompt asks to register/update Issue/SPEC, implement, verify, create/update PR, or run recovery, When UserPromptSubmit is handled, Then gwt records typed Action Obligation Records with required evidence kinds instead of only a generic dirty marker.
- AS-0707q-122: **Question-only answer does not force artifact mutation**: Given the user asks a status or design question that does not require artifact mutation, When the assistant answers without promising a new action, Then Stop may pass with a typed non-producing answer record and no Issue/SPEC edit, provided no open producing obligation remains.
- AS-0707q-123: **Promissory answer blocks without evidence**: Given the assistant says it updated, will update, implemented, will implement, verified, will verify, or says an action is required, When matching Action Evidence is absent or stale, Then Stop blocks and points to the exact missing action.
- AS-0707q-124: **Issue/SPEC obligation requires matching readback**: Given an obligation requires Issue/SPEC creation or update, When `issue.create`, `issue.comment`, `issue.spec.create`, or `issue.spec.edit` succeeds, Then the obligation closes only after the target owner/section/revision readback matches the requested action.
- AS-0707q-125: **Execution obligation requires control-plane evidence**: Given the user asks Execution to implement or verify, When the agent tries to report done, Then final prose is insufficient; the obligation closes only through Execution Control Record state plus accepted completion/verification evidence or a typed blocked exit.
- AS-0707q-126: **Gate recovery creates obligations**: Given Gate Doctor returns a Recovery Action Plan, When the agent resumes, Then each required recovery action becomes an obligation until the matching refresh/reverify/repair/backfill/user-verification evidence is recorded.
- AS-0707q-127: **Failed and partial actions do not settle obligations**: Given a tool command fails, a section write partially commits, readback fails, verification exits non-zero, or a PR mutation is rejected, When settlement runs, Then the obligation remains open or blocked with failure evidence.
- AS-0707q-128: **Action Bundle propagates obligations across lanes**: Given Intake produces an Action Bundle for Execution, When Start Work / Issue Monitor launches the Execution session, Then unresolved producing obligations and their evidence requirements are materialized into the Primary Execution Owner context.
- AS-0707q-129: **Multi-action prompts require full settlement or typed deferral**: Given one prompt requires multiple actions, When Stop or completion runs, Then every required obligation must be settled, or explicitly deferred as `dependent-follow-up`, `needs-human`, or `blocked` with reason and owner.
- AS-0707q-130: **Transcript scan is bounded and non-authoritative alone**: Given transcript parsing is available, When Stop scans assistant output for Promissory Answer, Then it stores only bounded excerpts/digests and creates/verifies obligations. If transcript scan is unavailable, existing explicit obligations still enforce; final gates never rely on transcript absence as pass evidence.
- AS-0707q-131: **Answer-only loops self-improve**: Given the same session repeatedly answers with unresolved obligations or claims action without evidence, When repetition crosses a threshold, Then gwt captures an `issue-spec-workflow` improvement candidate with stable dedupe.
- AS-0707q-132: **Prompt-to-action E2E covers answer, action, and evidence**: Given an intake-to-execution lifecycle includes question-only prompts, Issue/SPEC update requests, implementation requests, verification requests, Gate Doctor recovery, failed tool runs, and promissory final answers, When the lifecycle completes, Then only matching trusted evidence settles obligations and answer-only attempts are blocked.

#### 2026-07-07 Addendum: User Directive Supersession, Cancellation, and Phased Delivery Gate

- AS-0707r-133: **User cancellation stops old obligations**: Given the user cancels, withdraws, pauses, or says to ignore a previous instruction, When Stop, PreToolUse, completion, or PR handoff runs, Then matching open obligations, bundles, recovery plans, and execution records become `cancelled_by_user` or `scope_update_required`, and producing work cannot continue from the old directive.
- AS-0707r-134: **Scope shrink and expand are explicit**: Given the user narrows or expands scope while obligations are pending, When the directive is recorded, Then gwt stores `scope_delta` and recomputes active obligations. Removed scope cannot be completed or included in PR evidence as if still requested.
- AS-0707r-135: **Multiple pending prompts have deterministic precedence**: Given multiple prompts arrive before settlement, When obligations are reconciled, Then each obligation is cumulative, superseded, cancelled, or blocked-needs-human with a machine-readable reason. Silent last-writer-wins is not allowed.
- AS-0707r-136: **Contradictory automation pauses**: Given Issue Monitor or autonomous monitor wants to act on an owner whose latest user directive cancels, pauses, or changes scope, When monitor dispatch or PR readiness runs, Then automation pauses until fresh directive adoption/replan is recorded.
- AS-0707r-137: **Old Action Bundle and recovery lease are rejected**: Given an Action Bundle or Recovery Action Plan was created under an older directive epoch, owner revision, or gate decision, When an agent follows it after supersession or expiry, Then resulting evidence is rejected and Gate Doctor asks for refresh/replan.
- AS-0707r-138: **Final gates bind to active directive epoch**: Given verification, completion, PR Ready, Deliver, or merge evidence exists, When final gates run, Then the evidence must match the current active directive epoch and phase contract; evidence from cancelled or superseded directives is stale.
- AS-0707r-139: **Phase slice cannot claim whole owner**: Given #3248 is delivered in named phase slices, When P7A completes, Then it may only claim P7A acceptance and must not claim later P7B/P8/P9/P10/P11 obligations unless their phase contracts are also satisfied.
- AS-0707r-140: **Dependency graph blocks unsafe Ready**: Given a phase depends on Trusted Evidence Store, Verification Run Records, User Verification Records, Gate Doctor, or transport intents, When those prerequisite writers/gates are absent, Then the phase cannot be Ready; it remains Draft-only or blocked with missing dependency evidence.
- AS-0707r-141: **Traceability is complete before execution handoff**: Given a phase is ready for Execution, When launch context is materialized, Then every active acceptance scenario and FR in that phase maps to tasks and required tests/E2E artifacts. Unmapped requirements block launch or force planning refresh.
- AS-0707r-142: **Related owner boundaries are explicit**: Given #3248 references #3164, #1935, #1939, #3200, #3197, or future owners, When phase scope is computed, Then each related owner is classified as bundled-required, dependent-follow-up, reference-only, or external prerequisite with rationale and Ready impact.

#### 2026-07-07 Addendum: SPEC Artifact Operability and Phase Launch Packet Gate

- AS-0707s-143: **Phase slice is required for #3248 Execution launch**: Given Start Work or Issue Monitor launches #3248, When `phase_slice` is missing, unknown, stale, or lacks a traceability map, Then launch is blocked or planning refresh is required; broad `#3248` execution prompts are invalid.
- AS-0707s-144: **Large owner has artifact inventory**: Given #3248 sections exceed compact thresholds, When gwt-plan-spec or launch context prepares Execution, Then it emits an Artifact Operability Record with section sizes, routing, hashes, parse status, largest chunk size, budget, and readback refs.
- AS-0707s-145: **Execution receives compact launch packet**: Given an oversized owner, When Execution launch context is materialized, Then the agent receives a Phase Launch Packet for the requested slice instead of full oversized sections by default.
- AS-0707s-146: **Oversize writes fail closed or split safely**: Given a section edit exceeds body/comment/local operability budgets, When `issue.spec.edit` or planning writers run, Then they use supported split transport with integrity verification or return a blocked repair state; truncation and partial overwrite are never accepted.
- AS-0707s-147: **Stale hashes reject read, edit, launch, and completion**: Given an expected section hash or owner revision is bound to planning, launch, edit, completion, or PR evidence, When readback hash differs or split integrity fails, Then the evidence is stale and the operation blocks until refresh/replan.
- AS-0707s-148: **Phase-local E2E cannot satisfy full lifecycle acceptance**: Given a broad lifecycle task such as T-238 or T-253 is exercised in one phase, When dependent gates from later phases are absent, Then the evidence satisfies only mapped phase-local AS/FR and full lifecycle completion remains incomplete.
- AS-0707s-149: **P7A does not claim canonical completion or PR enforcement**: Given P7A completes, When final answer, Board handoff, completion evidence, or PR wording is produced, Then it may claim only intake artifact gate runtime behavior, #3164 capture helper, single-primary launch context, and evidence reporting; canonical `build.complete`, `execution.complete`, and `pr.create|edit|ready` enforcement belongs to P8/P10 unless those slices are included.
- AS-0707s-150: **Prompt dirty marker defers to typed obligations**: Given FR-138..FR-150 typed Prompt-to-Action obligations are available, When a prompt is classified, Then they supersede the coarse FR-016 latest-prompt dirty marker. Until then, FR-016 applies only to curation/producing prompts; pure status/question prompts must not be forced into Issue/SPEC mutation.
- AS-0707s-151: **Inspectable handoff and operability failures self-improve**: Given a large-owner handoff or repeated oversized write/split/hash failure, When the session reports status or blocks, Then it emits inspectable human and JSON handoff with packet id, owner revision, hashes, refs, omitted content markers, refresh/readback commands, and captures stable-dedupe self-improvement when the failure repeats.

#### 2026-07-07 Addendum: Mandatory Intake Artifact Inspection Gate

- AS-0707t-152: **Intake updates require independent inspection**: Given Intake will create or update an Issue/SPEC/plan/tasks or emit an Action Bundle that drives Execution, When the draft artifact is ready, Then gwt captures an Intake Inspection Snapshot and requires at least one Independent Intake Inspection before final handoff/completion.
- AS-0707t-153: **Inspection is read-only and bounded**: Given an Independent Intake Inspection runs, When reviewer agents inspect the snapshot, Then they may not mutate Issues, files, Board, git, PRs, or Work; they return structured findings only.
- AS-0707t-154: **Critical findings block completion**: Given inspection returns a critical finding about owner scope, phase launch, action obligation, traceability, verification gate, stale artifact, or Execution misrouting, When Intake tries to complete, Then completion blocks until the finding has an accepted fix with readback evidence or a typed defer/block owner.
- AS-0707t-155: **Finding disposition is mandatory**: Given inspection produces findings, When Intake updates the artifact, Then every finding is recorded in a Finding Disposition Ledger with disposition, rationale, affected AS/FR/task refs, and readback evidence.
- AS-0707t-156: **No silent waiver for high-risk Intake**: Given subagent or independent review tooling is unavailable, When the Intake change affects Execution launch, Issue/SPEC ownership, PR/verification gates, or user directive obligations, Then gwt must either use an equivalent independent review path or block/ask for explicit user-visible waiver; it must not silently skip inspection.
- AS-0707t-157: **Inspection evidence propagates to Execution**: Given Intake produces a Phase Launch Packet or Action Bundle, When Execution starts, Then the launch context includes inspection status, unresolved finding summary, disposition refs, and section hashes so the Execution agent knows whether it can proceed.
- AS-0707t-158: **Inspection failures self-improve**: Given Intake repeatedly completes without inspection, ignores findings, accepts answer-only disposition, or waives inspection without rationale, When Stop/completion runs, Then gwt captures an `issue-spec-workflow` self-improvement candidate with stable dedupe and blocks future equivalent completion.

#### 2026-07-08 Addendum: Execution Permission Readiness Gate

- AS-0708-159: **Execution launch forces skip permissions before prompt injection**: Given Start Work, Issue Monitor, `gwt-build-spec`, or `gwt-fix-issue` launches an Execution session, When launch materialization builds the provider command/config, Then `skip_permissions=true` is forced regardless of saved profile or last settings.
- AS-0708-160: **Issue Monitor does not consume queue resources on unsupported skip mapping**: Given Issue Monitor is about to launch an issue, When Execution Permission Readiness returns `unsupported_provider`, `missing_custom_skip_mapping`, or `skip_flag_dropped`, Then it must not create a GitHub claim, launch request, agent window, active slot, or completion evidence; the inbox shows an actionable provider/configuration block.
- AS-0708-161: **Provider flag preservation is verified**: Given any Execution launch path builds provider arguments/config, When Codex, Claude, Gemini, Copilot, Antigravity, OpenCode, or a custom agent is selected, Then the expected skip flag/config overlay is present or the launch blocks before prompt injection.
- AS-0708-162: **No skip-less Execution path exists**: Given a linked producing-work Execution session, When user settings, last settings, resume state, or custom agent defaults request interactive permissions, Then gwt still forces skip permissions or blocks unsupported mapping; it must not start an Execution agent that waits for provider permission.
- AS-0708-163: **Autonomous skip behavior remains scoped to #3200 merge semantics**: Given #3200 autonomous launch path is eligible, When it launches implementation or review agents, Then it also satisfies Forced Skip Permission. This addendum must not weaken #3200 and must not extend autonomous merge/user-verification bypass to non-eligible issues.
- AS-0708-164: **Permission readiness does not bypass workflow gates**: Given skip permissions are enabled for a normal Execution session, When the agent completes implementation, Then `gwt-verify`, user verification, PR readiness, owner freshness, and merge/transport gates remain required exactly as defined by the active phase contract.

#### 2026-07-09 Addendum: Intake Omission Evidence and Machine Lint Pre-Gate

- AS-0709a-165: **Machine lint precedes inspection**: Given Intake が Issue/SPEC/plan/tasks を更新する, When Intake Inspection Snapshot を確定する, Then 決定論 artifact lint（FR-188）が independent inspection より先に実行され、lint 違反は reviewer の検査予算を消費せずに structured finding として Finding Disposition Ledger に入る。
- AS-0709a-166: **Supersede consistency is lint-checked**: Given Amendment が既存の FR / 決定を supersede する, When lint が実行される, Then supersede された各箇所（FR・Out of Scope 決定・plan Summary 等）に Amendment を参照するインライン注記が存在しない場合、critical finding になる。
- AS-0709a-167: **GitHub-side readback evidence**: Given Intake が section を書き込んだ（bypass 経路を含む）, When 完了を宣言する, Then 完了 evidence にはローカル cache の再読だけでなく fresh な GitHub 実体 readback（pull 後の検証）が含まれる。
- AS-0709a-168: **Specced-but-unwired detection**: Given tasks が UI/入口の配線完了を主張している, When independent inspection が実行される, Then reviewer checklist は specced な entry の production call site 存在確認（grep evidence）を含み、implemented-but-not-wired のまま完了扱いになることを防ぐ。

#### 2026-07-09 Addendum: Failure-Point Knowledge Injection and Lane-Aware Deny Content

- AS-0709b-169: **AS-169**（Deny carries prior knowledge）: Given 過去に同型 block の回避策が work-notes memory または open gwt Issue に記録済み, When managed hook が同じ block 理由で deny を返す, Then deny 出力の末尾に関連 memory 見出しまたは Issue 番号と回避策の要約が「Known workarounds」節として同梱され, agent は追加検索なしで既知の回避策へ到達できる。
- AS-0709b-170: **AS-170**（Lane-reachable recovery only）: Given intake lane の session が owner 未リンクで mutating 操作を block された, When deny 出力が recovery 手順を案内する, Then 案内される手順はすべて当該 lane で実際に実行可能な操作であり, intake から到達不能な導線（例: 既存 Issue への owner link を前提とする操作）は含まれない。
- AS-0709b-171: **AS-171**（Fail-open lookup）: Given work-notes memory index が存在しない・検索が失敗する・時間上限を超過する, When managed hook が deny を返す, Then deny は現行文言のまま遅延なく返り, 知見同梱の失敗が block 動作自体を壊さない。

#### 2026-07-24〜2026-07-27 Bundled continuation authority mirror

- AS-0724-191〜199: **AS-191〜AS-199:** Mirror SPEC #2359 AS-90.1〜AS-90.10: conversation continuity and execution／generation are separate; one Continue work operation focuses the live owner or creates one successor;／missing conversation falls back with redacted handoff; readiness, probe, fence, activation, CAS, and／old-binding rejection precede success; precommit failure rolls back.
- AS-0724-200〜202: **AS-200〜AS-202:** Mirror valid legacy Blocked import, durable Prepared/Activated/Aborted restart／reconciliation, exact candidate cleanup, repository/root validation, and atomic Session replacement.
- AS-0724-203〜205: **AS-203〜AS-205:** Mirror exact durable PR/Host authority, genesis publication failure／terminalization/retry, and bounded pending-only recovery with no settled-history writes.
- AS-0724-206: **AS-206:** Missing durable Session metadata is not a continuation prerequisite when the Work／projection has one canonical owner/container and latest non-Shell agent; start one redacted handoff／candidate or fail with zero mutation on ambiguity.
- AS-0724-207: **AS-207:** Explicit owner kind, independent worktree-path/branch identity, normalized branch aliases,／exact Session filename/embedded project/worktree/branch/owner/agent identity, activation-time Work／tuple revalidation, and durable candidate-only recovery are all fail-closed.
- AS-0724-208: **AS-208:** The bundled continuation recovery retains same-public-id replacement Sessions, validates／the exact takeover/successor binding and capability epoch, authenticates the exact WorkAgentRef and／repository anchor, prefers exact Custom durable Sessions, rejects Shell refs, and prevents stale／owner activation or repair from overwriting a newer worktree-global current owner.
- AS-0724-209: **AS-209:** Before bundled Activated repair, the exact candidate capability epoch and binding are／proven; missing WorkAgentRef identity and branch-divergent Session authority are rejected without／mutation. Host built-in Agent launches probe a direct runner and use only a healthy supported／package-runner fallback, with clean Prepared abort when no healthy runner exists.

#### 2026-07-27 Addendum: Identifiable and Actionable User Verification Handoff

- AS-0727-210: **AS-210 — Target is unambiguous across concurrent agents:** Given multiple／agents and gwt instances are running, when `gwt-verify` requests user／verification, then the request names the owner, Work Purpose, requesting／agent/session stable ID, branch, absolute worktree, commit, runtime-specific／Prepared Instance ID, and URL or launch target before any instructions.
- AS-0727-211: **AS-211 — Purpose states the achieved behavior:** Given a verification／request, when the user reads the Success Goal, then they can understand what／changed and what outcome establishes success without reading the diff or／prior conversation.
- AS-0727-212: **AS-212 — Checks are executable and objectively decidable:** Given a manual／check, when it is presented, then it names the exact click, input, command, or／navigation action and the expected resulting state. Passive "confirm",／"check", or "verify" wording alone is insufficient.
- AS-0727-213: **AS-213 — Prepared target identity is carried through the route:** Given the／target is a browser, WebView, GUI, CLI, or TUI application, when the handoff is／emitted, then build states what the agent already completed, launch focuses／the exact Prepared Instance ID without starting a second runtime, and／navigation identifies the affordances used to reach the behavior.
- AS-0727-214: **AS-214 — Unprepared states are not delegated to the user:** Given an edge or／failure state cannot be safely reached in the prepared target, when the／checklist is generated, then that state is listed as Automated-only Evidence／with its exact command and named scenario instead of as a manual checkbox,／and the same command is present as PASS in Executed.
- AS-0727-215: **AS-215 — Result selection remains bound to the target:** Given the user／chooses Confirmed, Rejected, or Skip with reason, when the result is recorded,／then the handoff context still identifies the same owner, requesting／agent/session, commit, and Prepared Instance ID.

#### 2026-07-29 Addendum: Delivered-owner Inspection and Git-free No Action

- AS-0729a-216: **AS-216 — Delivered owner defaults to Inspection**: Given an owner is closed and the configured base already contains the worktree source state, when the user opens or continues it without explicitly requesting follow-up work, then gwt starts Inspection with zero Execution/Work/obligation mutation and does not request verification, commit, push, or PR evidence.
- AS-0729a-217: **AS-217 — Explicit same-owner follow-up**: Given a delivered owner is in Inspection, when the user explicitly starts follow-up work, then gwt creates one fresh producing generation linked to the same owner without reopening the GitHub Issue. If the requested scope is materially different, intake routes it to a new Issue before producing work.
- AS-0729a-218: **AS-218 — Git-free No Action recovery**: Given a producing generation was accidentally materialized for a delivered zero-diff owner, when the agent records `execution.no_action` with a non-empty reason and machine-proven zero source surface, then gwt writes a trusted audit, discards only the exact provisional Work/Session assignment, preserves all predecessor ECR bytes, settles related action obligations as No Action, and requires no Git commit, push, verification run, or PR.
- AS-0729a-219: **AS-219 — No Action fails closed on real work or foreign authority**: Given source changes, an unverified base, a foreign Session/binding, a replacement Work, or ambiguous owner state exists, when `execution.no_action` is requested, then gwt refuses with an actionable diagnostic and changes no ECR, Work, Session, Git, or obligation bytes.
- AS-0729a-220: **AS-220 — Host mismatch is zero-mutation**: Given the running Host lacks or rejects the required execution-generation contract, when an Inspection or explicit follow-up launch is requested, then a side-effect-free preflight detects the mismatch before generation/Work materialization, returns the user to Inspection, and identifies the running Host plus the required update/restart action. HTTP 404, 409, invalid receipts, and unavailable routes never create a terminal generation.
- AS-0729a-221: **AS-221 — Legacy evidence remains immutable**: Given a legacy, integrity-missing, Blocked, Completed, or tampered predecessor exists, when Inspection, explicit follow-up, or No Action recovery runs, then the predecessor is never rewritten. Any successor or recovery audit records the predecessor byte hash and exact owner/session evidence separately.

#### 2026-07-29 Addendum: Blocking Gate Merge Acceptance

- AS-0729b-222: **AS-222 — Complete blocking-gate evidence**: Given a new or changed blocking gate, when its implementation is proposed for merge, then the plan and verification evidence name an agent-reachable recovery operation, diagnostic visibility for both the requirement and current state, a positive test proving the invalid state is rejected, and a false-positive negative test proving legitimate work is not rejected.
- AS-0729b-223: **AS-223 — Incomplete gate contract cannot merge**: Given any one element of the Blocking Gate Acceptance Bundle is missing, when readiness or merge acceptance is evaluated, then the change fails the quality gate and remains unmergeable until the missing contract and evidence are supplied.
- AS-0729b-224: **AS-224 — Warning-only policy stays non-blocking**: Given a policy emits diagnostics without denying progress, when gate governance is evaluated, then it is classified as warning-only and is not required to invent a recovery operation or Stop block.

#### 2026-08-03 Addendum: Governance Effect/Cause Kernel and Staged Protected Enforcement

- AS-0803-225: **AS-225 — Operation-local kernel and recovery reachability**: Given a JSON operation or hook policy reports a governance failure, when its result is serialized or diagnosed, then the operation-specific outcome remains authoritative and additive effect/cause/fingerprint/state/generation/audit metadata is preserved. Every advertised recovery passes the same side-effect-free prerequisite evaluator used by execution; unavailable candidates are diagnostic only.
- AS-0803-226: **AS-226 — Observe/reversible liveness**: Given valid authority/integrity and governance infrastructure failure, when read-only, low-risk local work, scratch-repository work, or Draft create/edit is requested, then it remains reachable with warning plus structured audit. Audit persistence failure warns rather than blocks these effects.
- AS-0803-227: **AS-227 — Protected boundary**: Given authority/integrity/managed-identity failure, destructive/irreversible mutation, append-only external message/review resolution, or Ready/merge/release/verified terminal effect, when proof or audit is missing, then the effect remains zero-mutation fail-closed and cannot auto-expire or suspend.
- AS-0803-228: **AS-228 — Soft suspension and reset**: Given a suspendible obligation, when structural governance failure is proven, then attempt one suspends; when the same transient fingerprint repeats, attempts one/two warn and attempt three suspends. Success or cause/target-state/generation/fingerprint change resets, and protected evidence never suspends.
- AS-0803-229: **AS-229 — One-shot aggregate Stop**: Given multiple active Stop checkers, when Stop runs, then every checker evaluates once, warnings/suspensions/protected blockers appear in one deterministic response, deferred capture/refresh commits at most once, and only an operation-local reachable next action is suggested. No hidden blocker is revealed on an unchanged second invocation.
- AS-0803-230: **AS-230 — Observe-only semantic rollout**: Given managed/scratch repositories and read-only/reversible/protected commands, when the semantic classifier first ships, then it records target/effect observations and false-positive diagnostics without activating new classifier-driven protected denies. Authorization remains at exact operation/transport sinks.
- AS-0803-231: **AS-231 — Single-use intent and simultaneous activation**: Given a protected remote mutation, when the final rollout ships, then the sanctioned wrapper issues and consumes an intent bound to operation, owner, Session, generation, repository, target/PR, base/head, reviewed SHA, effect, expiry, nonce/attempt, and readback. Missing/expired/replayed/mismatched/response-unknown intent denies transport. Protected classifier enforcement activates in the same slice as writer/consumer/readback and not before.

#### 2026-08-04 Addendum: Completed-generation PR Handoff Liveness

- AS-0804-232: **AS-232 — Authentic lifecycle-prefix receipt reaches Ready PR mutation**: Given the exact owning Session has a settled Work receipt bound to the Active head, when the same generation appends a Completed lifecycle event and performs Ready `pr.create`, then the receipt is authenticated as a lifecycle prefix, the settlement gate passes, and external PR transport occurs exactly once without another Work event, commit, verification run, or generation.

#### Issue #4237: Launch provenance and autonomous confirmation

- AS-4237-1: AC-4237-1: Provenance reaches both launch kinds and actual agent arguments.
- AS-4237-2: AC-4237-2: Autonomous confirmation is rejected before any side effect,／including durable autonomous sessions without the legacy environment marker.
- AS-4237-3: AC-4237-3: Manual confirmation and autonomous deferred/n/a remain valid;／the same session can correct the result and retry.
- AS-4237-4: AC-4237-4: Focused regression tests and the affected full matrix pass.

### 原典の成功基準（原典の ID を保持）

原典（Issue #3248 の spec コメント）が `SC-N` の ID で定義する成功基準を、原典の ID と文面のまま 1 行ずつ収録する（範囲指定の定義は範囲のまま。原典に SC-242 の定義行は無い）。

- SC-211〜SC-216: Bundled lineage/capability/frontend/restart verification mirrors primary SC-410〜SC-416.
- SC-217〜SC-219: Legacy Blocked, restart recovery, exact authority, foreign-root refusal, retryable cleanup, and atomic persistence pass focused/full verification and independent review.
- SC-220〜SC-222: Exact PR authority, genesis failure retry, and bounded pending-only recovery pass their RED/GREEN and full matrix.
- SC-223: Projection-only no-Session recovery produces one handoff candidate and no session_metadata_missing error.
- SC-224: Owner-kind, branch/path, Session identity, final revalidation, and candidate-only recovery regressions pass with canonical readback, independent re-review, and isolated browser confirmation.
- SC-225: Same-public-id replacement, exact takeover binding, Prepared/Activated foreign-owner CAS, foreign repository, Custom durable, ref mismatch, Shell, and dedup regressions pass the final matrix.
- SC-226: Capability-mismatch response-loss repair, missing ref identity, branch-divergent durable recovery, broken direct runner fallback/abort, and exact browser-click Agent Ready regressions pass.
- SC-227: A handoff generated for Issue #3348 can be distinguished from all other running agents and instances using only its Work Purpose, requesting agent/session stable ID, code identity, and runtime-specific Prepared Instance ID in the handoff text.
- SC-228: Every manual checkbox states one reachable Action and one expected result, and no unreachable state is presented as a user action.
- SC-229: The canonical skill, user-verification guide, Claude/Codex copies, and managed asset tests all enforce Target Card, Success Goal, Action →Expected, Manual Feasibility, and Executed-PASS evidence-link requirements.
- SC-230: Focused and full verification pass, and the Issue #3348 handoff is reissued in the new format against the isolated target instance.
- SC-231: Reopening Issue #3290 from a base containing PR #3328 creates Inspection only and leaves ECR, Work events, Git status, verification state, and PR state byte-identical.
- SC-232: Explicit follow-up on the same closed owner creates exactly one fresh authorized generation without reopening the Issue; separate scope is routed to a new owner.
- SC-233: Focused recovery tests prove `execution.no_action` succeeds with zero source surface and no Git mutation, is idempotent, preserves predecessor bytes, discards only the exact provisional assignment, and refuses dirty/foreign/replaced/ambiguous cases.
- SC-234: Host compatibility tests prove 404, 409, unavailable, invalid, and version-mismatched probes leave generation, Session, Work, obligation, and Git stores unchanged and render an actionable Inspection-state diagnostic.
- SC-235: Full affected tests, strict lint, coverage at or above the repository threshold, independent security review, and an isolated old-Host/new-client browser scenario pass before delivery.
- SC-236: Canonical and materialized planning/verification guidance contain the same four-element merge-acceptance contract and drift tests pass.
- SC-237: Each affected gate has a positive rejection test and a false-positive negative test, and its diagnostic names a reachable recovery operation whenever it blocks.
- SC-238: Fault-injection tests prove every advertised recovery is executable under the same snapshot, observe/reversible governance failures do not globally block, Draft remains reachable, and one-shot Stop converges without hidden blockers.
- SC-239: Security-negative tests prove zero protected fail-open, byte-identical state on authority/integrity/identity mismatch, no protected suspension, and low-risk audit failure warns while protected audit failure denies.
- SC-240: Mixed-version, expiry, replay, response-loss, readback-mismatch, concurrent attempt, and auto-merge no-double-send tests pass; protected enforcement is absent in observe-only slices and activates atomically with exact intent transport.
- SC-241: RED/GREEN focused and lifecycle integration tests prove Active settlement → commit/push → verification → Completed → ambiguous handoff prompt → Ready PR create, with diagnosis/gate agreement and exactly one transport. Foreign Session, predecessor generation, tampered or arbitrary head, takeover suffix, missing/unsettled receipt, Active prompt, explicit new implementation prompt, and tampered Completed authority remain fail-closed. Strict Rust tests, format, clippy, coverage at least 90%, canonical SPEC readback, and non-UI verification pass.
- SC-243: AS-239〜243 / FR-261〜267 の RED→GREEN 回帰、focused/full Cargo tests、strict format/clippy、managed asset parity、coverage 90% 以上、canonical SPEC readback が成功する。実 PR 1 件が Draft create → CodeRabbit review/thread 対応 → 担当 agentの `pr.ready` → auto-merge の順で着地し、UI 変更なしの User Verification Result は `n/a` とする。

## 非機能要件

- NF-001: hook hot path は Gate Performance Budget を守らなければならず、無制限な remote call や重い処理を hot path で行ってはならない（FR-132）
- NF-002: 最終 gate（evidence 受理、completion、Ready/merge、trusted mutation）は fail-closed でなければならない（FR-134）
- NF-003: gate diagnostics は quiet-by-default とし、失敗／疑わしい状態は修復に十分な詳細で観測可能でなければならない（FR-133）

## 依存仕様

- skill-system-and-hooks（#1935: managed-hook 配布・health/doctor substrate の owner）
- intake-lane-removal（#3245: lane 機構撤去の実装 owner。本 SPEC の lane scope を supersede）
- session-kind-hooks-guidance（#3247: session-kind 初版。本 SPEC が一般化した前提）
- autonomous-work-model（#3214: launch entrypoint と概念モデル）
- issue-auto-improve-monitor（#3165）／issue-monitor-autonomous-mode（#3200）: Monitor status と autonomous gate の連携先
- #3393（governance liveness と protected transport の実装 owner）、#2359（Work/Session projection と Host recovery、continuation mirror の primary）、#3164（self-improvement capture の連携先。Retirement 済み）
- いずれも本ファイルの depends_on には含めない（所有分担の記録として本節に留める）

## 設計

所有境界（2026-08-07 Baseline）: managed-hook の配布・health/doctor substrate は #1935、governance liveness と effect/cause／protected transport の実装は #3393 P6、Work/Session projection と Host recovery は #2359、launch entrypoint は #3165／#1921／#3431 が owner。本 SPEC は entrypoint ごとの spawn／UI／projection を重複実装しない。T-383〜T-390 は #3393 T-601〜T-612 の traceability mirror であり本 SPEC の独立 backlog ではない。

PM 裁定による分割（2026-09-21）: 残件は子 Issue #4541〜#4546 に分割された。内訳の詳細は原典 Issue の PM コメント（2026-09-21）に記録されている。

Edge Cases（原典）: lane file が破損／未知 lane id の場合は execution 既定（fail-safe）。`stop_hook_active:true` では全 stop-block を短絡する。state file の parse/IO エラーは fail-open。provider surface が一部のみ存在する worktree では存在する surface のみ更新する。Stop イベントの envelope 制約（hookSpecificOutput 不可）により systemMessage を維持する。

## 変更履歴

- 2026-12-04: Issue #3248 から転記（version 1, revision 1）
- v1 r2（2026-12-08、#8149）：受け入れ基準の節の末尾に「原典の受け入れシナリオ（原典の節と番号を保持）」を追加し、AC-008〜AC-031 に当たる原典（Issue #3248 の spec コメント）の項目 198 件を、原典の 30 節に分けて原典の文面のまま収録した。既存の要件・受け入れ基準の行は変更なし。収録していない 11 件は転記注記に記した。
- v2 r1（2026-12-08、#8149）：機能要件のうち原典（Issue #3248 の spec コメント 7176659995／7176660559／7176660869／7176661258／7176661575）に同じ ID の定義行がある 239 行を原典と突き合わせ、要約・切り詰めで条件・数値・識別子が落ちていた 159 行（切り詰め・要約 156、別の文面 3）を原典の定義の全文へ差し替えた（同文 77 行と、同文に注記だけを足した 3 行は変更なし。差し替えた行の行末の注記 6 件は残した）。原典に定義行があり仕様に無かった 41 件（AC 18、SC 23）を原典の ID のまま足した。AC-008〜AC-031 と原典の受け入れシナリオ（AS-…）の行は変更なし。
