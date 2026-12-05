---
id: managed-hooks-v2
title: gwt Managed-Hooks v2（Execution Control / Evidence / Gate 契約）
area: skills
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 3248
supersedes_issues:
  - 3248
---

# gwt Managed-Hooks v2（Execution Control / Evidence / Gate 契約）

> 転記注記: 原典は Issue #3248 のコメント格納型 SPEC（最新版は 2026-11-25 再投稿の 5 分割コメント、コメント [43]〜[47]。旧版は 2026-09-22 の 4 分割コメント [38]〜[41]）。原典の FR-001〜FR-268（うち FR-194〜FR-215 は原典が archived continuation index として定義を再掲しない範囲指定、FR-216〜FR-228 は #2359 の mirror 範囲指定）と FR-4237-001〜FR-4237-004 を転記した。受け入れシナリオは本文シナリオ 1〜7 を AC-001〜AC-007 へ、Addendum 群の AS 群を AC-008〜AC-031 へ、成功基準を AC-032〜AC-038 へ対応付けた（対応表は specs/MIGRATION.md）。**状態注記**: 2026-08-07 Current Baseline（normative）が下位本文に優先する。本 SPEC は現在 lane／Intake の SPEC ではなく、linked-owner Execution の control／evidence／gate 契約を所有する。初期 FR-001〜FR-011、Intake／lane／`SessionKind`／lane file／reduced skill set を前提とする要件、および Intake artifact gate の lane 固有部分は #3245（PR #3429）により superseded であり再実装しない。2026-09-21 の PM 裁定で本 SPEC は close され、残件は子 Issue #4541〜#4546 に分割された（lane-first の T-001〜T-097 は PR #3429 で削除済みの死んだ scope、T-329〜T-334 は着地済み）。broad な `SPEC #3248` launch は禁止であり、実行は current task cluster と direct owner を明記して行う。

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
- FR-002: LaneProfile は `guidance_variant`／`skill_set`／`policy_flags` を宣言し、差別化はすべて profile 参照で行う（superseded）
- FR-003: launch は解決した lane を worktree の lane file（source of truth）に materialize しなければならない。`GWT_SESSION_KIND` env は fast-path として併存してよい（superseded）
- FR-004: hook 実行は単一の HookContext（session／lane profile／workspace projection／board scope）を 1 回だけ解決し全 handler に注入しなければならない。handler 個別の重複ロードを廃する
- FR-005: 4 つの skill-*-stop-check を単一の汎用 StateFileStopCheck に統合し、fail-open／session 一致／stop_hook_active を共通ロジックで一貫させる
- FR-006: PreToolUse policy を HookContext 上の順序付き lane-aware gate pipeline として再構成する
- FR-007: board_reminder を state／decision／render に分割し、Work-state reminder の出し分けを LaneProfile.policy_flags で制御する（lane 固有部分は superseded）
- FR-008: managed hooks の materialize を provider-agnostic な単一 generator に統合し、binary-path 解決／marker マージ／shell 形式／credential bridge を共通化する。各 provider は transport shape 宣言のみを持つ
- FR-009: 既存不変を維持しなければならない — stop_hook_active fail-safe、parse/IO エラー fail-open、user hook 100% 保存、既存 provider surface のみ更新、Stop envelope 制約、multi-agent transport（GWT_SESSION_ID）、lane file 欠落 → execution 既定の後方互換
- FR-010: 移行は strangler-fig（big-bang 禁止）で行い、各 phase で既存 hook テストを GREEN に保ち、各 phase が単独配信可能でなければならない
- FR-011: 差別化 4 面（reduced skill set／production code 編集ブロック／完了 Stop-check／lane 別 SessionStart 導線）を LaneProfile.policy_flags として実装する（superseded）

### Intake Artifact Gate Hardening（FR-012〜FR-019、lane 固有部分は superseded）

- FR-012: `intake.outcome.record` JSON operation を追加し、current session の intake outcome を worktree-local state に保存しなければならない。Issue/SPEC outcome は number、`no_action` は非空 reason を必須とする
- FR-013: `issue.create`、`issue.comment`、`issue.spec.create`、`issue.spec.edit` の成功時、resolved lane が intake かつ `GWT_SESSION_ID` がある場合は該当 outcome を自動記録しなければならない。Board 投稿は outcome として扱ってはならない
- FR-014: Stop chain に intake completion hard gate を追加し、`completion_gate` が true の lane で valid outcome が無い場合は StopBlock しなければならない
- FR-015: Execution lane、旧 worktree、lane file 欠落時の挙動は不変とし、intake outcome gate は発火してはならない
- FR-016: Intake lane は各 `UserPromptSubmit` で artifact requirement を dirty とし `required_since` を保存しなければならない。Stop は `recorded_at >= required_since` の valid outcome がある場合だけ通す（FR-168 により typed obligations へ supersede 予定）
- FR-017: Board entries と自然言語の回答は intake artifact gate を満たしてはならない
- FR-018: Lane policy は self-improvement を capture と stop handling に分割しなければならない（#3164 関連。2026-09-05 の #3164 Retirement と #3245 の lane 廃止により、LaneProfile `policy_flags` からの `self_improvement_stop`／`self_improvement_capture` 除去が関連裁定）
- FR-019: P7 completion は #3164 の workflow auto-capture helper 契約を required implementation scope に含まなければならない

### Multi-Issue Primary Owner Bundle（FR-020〜FR-027）

- FR-020: Intake artifact updates for multi-Issue work must classify every related owner as bundled-required, dependent-follow-up, or reference-only
- FR-021: Bundled-required scope must be represented in the Primary Execution Owner's tasks and completion criteria, not only in the related Issue/SPEC
- FR-022: Execution guidance／build completion must treat bundled-required scope as part of the Primary owner
- FR-023: Dependent follow-up owners must be recorded with explicit ordering and must not block Primary completion unless marked bundled-required
- FR-024: Execution guidance and completion gates must require one Single Primary Execution Agent/Session for the bundled-required scope
- FR-025: Completion gates must require a Verification Evidence Bundle for both Primary and bundled-required scope
- FR-026: E2E or managed-hook lifecycle coverage is required when the change affects workflow hooks, GUI/session lifecycle, StopBlock behavior, or user-visible coordination flow
- FR-027: Helper subagents may be used only as subordinate contributors. The primary Execution agent/session remains responsible for integration, final test execution, evidence recording, and done/PR handoff

### Build Completion Evidence Gate（FR-028〜FR-032）

- FR-028: `build.complete` for `gwt-build-spec` must require a structured Build Completion Evidence Manifest and validate it before deactivating the build state
- FR-029: `build.complete` must validate that the current `GWT_SESSION_ID` matches the active build state's `session_id`
- FR-030: The manifest must include Primary Execution Owner, bundled-required owner coverage, files or behavior surfaces changed, tests added/updated, verification commands with results, E2E/managed-hook lifecycle result when required, and User Verification Result status
- FR-031: If required E2E/managed-hook coverage cannot run, the agent must use a blocked build exit with blocker reason and missing verification. It must not call `build.complete`
- FR-032: PR create/update gates must consume the stored build completion evidence and refuse handoff when the manifest is missing, stale, from another session, or lacks required E2E／User Verification evidence

### Execution Control Plane Coverage and Provenance（FR-033〜FR-040）

- FR-033: Execution launch must create or refresh an Execution Control Record for both linked SPEC and linked plain Issue sessions
- FR-034: `gwt-fix-issue` must be covered by the same lifecycle／StopBlock／completion evidence gate as `gwt-build-spec`
- FR-035: Verification evidence accepted by completion gates must be tool-generated. `gwt-verify` and E2E/managed-hook lifecycle runners must emit Verification Run Records bound to session id, owner, worktree, HEAD/diff fingerprint, changed-surface classification, command exits, artifacts, and User Verification Result
- FR-036: Completion gates must reject evidence that is handwritten-only, stale, from another session, for another owner, for another HEAD/diff fingerprint, missing bundled-required coverage, or missing required E2E/User Verification result
- FR-037: `pr.create`, `pr.edit`, and `pr.ready` JSON operations must enforce PR Handoff Gate for producing-work Execution sessions. Skill guidance is not sufficient
- FR-038: Exemptions for non-producing flows must be typed, tested policy profiles with their own evidence requirements. There must be no generic agent-supplied "skip evidence" escape hatch
- FR-039: Completion/PR gate rejections caused by missing/stale evidence must feed the #3164 self-improvement capture helper with stable dedupe after repeated violation（#3164 Retirement 後は capture 先の扱いを同 SPEC の置換経路に従う）
- FR-040: Autonomous mode may satisfy User Verification Result only through a monitor-signed autonomous gate record bound to reviewed SHA and branch-protection/CI/review evidence. Agent-supplied `skipped(autonomous-mode)` must be rejected

### Authorized Ownership Transfer and Trusted Evidence Store（FR-041〜FR-047）

- FR-041: Execution Control Record must support authorized ownership transfer with reason, previous session id, next session id, timestamp, and writer identity. Completion by a non-owner session must be rejected unless this transfer exists
- FR-042: Launch/start gates must detect concurrent active Execution Control Records for the same owner and reject or require explicit transfer
- FR-043: Verification and execution evidence must live in a Trusted Evidence Store written only through dedicated control-plane operations or runner paths
- FR-044: Evidence records must be tamper-evident. Completion/PR gates must reject records with invalid hash chain/signature, missing writer identity, mismatched session/owner/HEAD, or direct-file-edit footprints
- FR-045: The trusted verification writer must be `gwt-verify`, an E2E/managed-hook lifecycle runner, or monitor autonomous control plane
- FR-046: PR handoff evidence must include the ownership transfer chain when the completing session differs from the launch session
- FR-047: Rejected tamper/concurrent-owner attempts must feed self-improvement capture and Board-visible diagnostics without exposing secrets or enabling bypass

### User Verification Provenance and Matrix Coverage（FR-048〜FR-057）

- FR-048: User Verification Result must be represented as a trusted User Verification Record. `confirmed`, `skipped`, and `n/a` must not be accepted from agent prose, PR body text, or free-form completion manifests
- FR-049: `confirmed` records must include user/source identity, owner, session, HEAD/diff fingerprint, surface/URL, timestamp, and artifact references where applicable
- FR-050: `n/a` must be computed from changed-surface classification and verification plan. Agent-supplied `n/a` is not authoritative
- FR-051: `skipped(<reason>)` is accepted only from explicit user skip flow or monitor-signed autonomous gate
- FR-052: `gwt-verify` must emit a Verification Plan Record before execution and a Coverage Map after execution. Both must be stored in the Trusted Evidence Store and bound to session/owner/HEAD
- FR-053: Completion/PR gates must validate Coverage Map completeness against the Verification Plan. Inconclusive items are not pass. Typed Quarantined Failures are a distinct auditable disposition rather than PASS
- FR-054: Verification Plan derivation must include changed files/surfaces, owner acceptance scenarios, `tasks`／bundled-required owners, project AGENTS/CLAUDE requirements, runner inventory, and required E2E/user verification classification
- FR-055: Test/gate/config changes must trigger heightened verification and cannot rely solely on the modified gate's own success result
- FR-056: Automated E2E evidence and User Verification Record are separate evidence types. Completion gates must require both when the plan says both are needed
- FR-057: Rejected fake/narrow/inconclusive verification attempts must feed self-improvement capture after repeated violation with stable dedupe and actionable diagnostics

### Active Execution Artifact Revision Gate（FR-058〜FR-066）

- FR-058: Execution Control Record must store Owner Artifact Snapshots for the Primary owner and all bundled-required owners at launch and after each accepted refresh
- FR-059: `issue.spec.edit`, Issue/SPEC update operations, and issue cache refresh/pull must produce or expose Artifact Revisions
- FR-060: Completion and PR gates must refresh or validate latest owner Artifact Revisions before accepting evidence. They must reject stale snapshots
- FR-061: Owner artifact updates during active Execution must mark the corresponding Execution Control Record as stale
- FR-062: Execution must provide an explicit refresh/adopt operation that loads latest owner artifacts and records impact classification
- FR-063: Artifact Update Impact defaults to blocking when missing or ambiguous. Only typed classifications may avoid re-verification
- FR-064: Verification Run Records and User Verification Records must bind to Owner Artifact Snapshot revision in addition to HEAD/diff fingerprint
- FR-065: Intake updates that affect active Execution owners must surface Board/diagnostic notification to the owning Execution session
- FR-066: Repeated attempts to complete or PR handoff against stale owner artifacts must trigger self-improvement capture with stable dedupe

### Artifact Update Atomicity and Freshness Gate（FR-067〜FR-076）

- FR-067: Issue/SPEC mutation operations that can affect active Execution owners must require or derive a fresh remote Expected Artifact Revision before writing
- FR-068: Active-owner artifact updates must acquire an Artifact Write Lease keyed by owner kind/number. Silent last-writer-wins is not allowed
- FR-069: `issue.spec.edit` and related operations must bind expected owner revision metadata, section hashes, and writer session id, and must expose the committed Artifact Revision on success
- FR-070: Multi-section owner updates must be represented as one Artifact Write Transaction. Gates must reject in-progress, aborted, failed, or partially committed transactions
- FR-071: If the backing GitHub mutation path cannot provide CAS-equivalent safety for active-owner writes, the operation must fail closed or record a blocking `conflict_repair_required` state
- FR-072: Successful artifact writes must perform remote post-write readback, verify changed section hashes, update the cache from the remote snapshot, and persist the committed revision in the trusted control plane
- FR-073: Active Execution stale marking must happen from committed Artifact Write Transaction records, not from best-effort Board posts
- FR-074: Completion and PR gates must fetch or validate fresh remote owner revisions immediately before accepting evidence or mutating GitHub PR state
- FR-075: Low-level Issue/SPEC mutation operations must detect active owner scope and route through the transaction/freshness gate. There must be no raw mutation bypass
- FR-076: Artifact update conflicts, CAS-unavailable blocks, partial transaction failures, and repeated stale completion attempts must feed self-improvement capture with stable dedupe and Board-visible diagnostics

### Runtime Stale Interruption and Legacy Backfill Gate（FR-077〜FR-085）

- FR-077: PreToolUse workflow policy must consult Execution Control Record state for linked producing-work sessions and deny mutating tools when state is `stale`, `conflict`, `transaction_in_progress`, `backfill_required`, `blocked`, or schema-incompatible
- FR-078: UserPromptSubmit／SessionStart must inject a Runtime Stale Interruption context for stale/conflict/backfill-required Execution sessions
- FR-079: Stale-safe operation allowlist must be explicit and tested. It allows read-only inspection, owner refresh/adopt/backfill, Board/diagnostics, memory/self-improvement, and blocked reporting, and denies production source edits, pass-evidence verification runs, PR mutation, autonomous review/merge, and child execution launch
- FR-080: Existing running/resumed sessions with linked Issue/SPEC but missing Execution Control Record must be detected at hook boundaries and canonical JSON gates, and backfilled or moved to `backfill_required`
- FR-081: `workflow_bypass` and legacy hook fail-open policy must not bypass stale/conflict/backfill-required owner control for producing-work mutations or PR/completion gates
- FR-082: Issue Monitor autonomous mode must pause review/merge/PR-ready/verification dispatch for stale or backfill-required owner state
- FR-083: Subordinate or resumed sessions linked to the same Primary owner must inherit the Primary Execution Control Record state or perform authorized transfer/adoption before mutating work
- FR-084: Execution Control Record schema/version incompatibility must be detected by runtime hooks and final gates. Completion/PR gates must fail closed until migration/backfill succeeds
- FR-085: Runtime stale interruption, legacy backfill blocks, bypass attempts, and autonomous stale pauses must feed self-improvement capture after repeated violation

### Repo-Scoped Execution Control Store and Recovery Gate（FR-086〜FR-095）

- FR-086: Execution Control Records, Verification Run Records, User Verification Records, Artifact Write Transactions, write leases, ownership transfer chains, and completion/blocked evidence must use a repo-scoped trusted store keyed by normalized repo identity
- FR-087: Launch, hook, Issue/SPEC mutation, verification, completion, and PR JSON operations must resolve the same repo-scoped store via `GWT_REPO_HASH` or repo identity detection. If identity is missing or ambiguous for an active GitHub owner, producing-work gates fail closed
- FR-088: Store health validation must run at runtime hook boundaries and final JSON gates. Missing store, unreadable records, broken tamper chain, stale schema, inconsistent lease/transaction state, or writer mismatch blocks mutating work until repair succeeds
- FR-089: Worktree-local `.gwt/skill-state` remains allowed only as a convenience cache for skill lifecycle UX. Gates must ignore local success when repo-scoped control state disagrees or is unavailable
- FR-090: Recovery/backfill must reconstruct only minimal owner/session/snapshot/blocking state from trusted sources. It must not fabricate passing evidence from logs, Board prose, or agent summaries
- FR-091: Retention/GC policy must preserve active/open owner records, records referenced by PRs, unresolved conflicts, and tamper-evident chain roots. GC of expired completed records must be audited
- FR-092: Cross-worktree event fanout must notify active sessions after repo-scoped state changes, but all gates must also pull the store directly. Notification failure is diagnostic only
- FR-093: Legacy worktree-local execution/evidence files must be migrated or backfilled through typed operations. If migration cannot prove trust/provenance, the session becomes `backfill_required`
- FR-094: Direct agent writes to repo-scoped execution/evidence store paths must be denied by hook policy where observable and rejected by tamper validation where not observable
- FR-095: Store health failures and related abuse attempts must feed self-improvement capture with stable dedupe and Board-visible diagnostics

### Remote Owner Freshness Gate（FR-096〜FR-105）

- FR-096: Execution Control Record must store Remote Owner Freshness Tokens for Primary and bundled-required owners separately from Issue cache/index freshness
- FR-097: Producing-work PreToolUse, interruption injection, verification evidence acceptance, autonomous monitor tick, and child execution launch must require a current owner freshness lease or a successful remote stale pull
- FR-098: Remote stale pull must compare latest remote Artifact Revision against the stored Owner Artifact Snapshot and mark Execution stale on mismatch
- FR-099: Issue cache TTL, search index health, and startup fail-open freshness must not satisfy Execution owner freshness
- FR-100: Network/auth unavailable, GitHub API failure, rate-limit, remote parse failure, or ambiguous owner revision while freshness is expired/missing must produce `remote_freshness_unknown`／typed blocked state. Mutating work, pass evidence, completion, and PR mutation fail closed
- FR-101: Completion and PR gates must never rely solely on freshness token TTL. They always perform immediate fresh remote owner validation or fail closed
- FR-102: Freshness validation must cover all bundled-required owners independently
- FR-103: Runtime freshness polling must be bounded and UX-aware. Hooks may use local token checks in hot paths
- FR-104: Remote freshness failures and bypass attempts must feed self-improvement capture with stable dedupe and Board-visible diagnostics
- FR-105: E2E/managed lifecycle coverage must include cross-machine owner update, expired token, offline/network failure, rate-limit block, bundled-required owner freshness, parse failure, runtime stale interruption, refresh/reverify, and final PR fresh validation

### PR Lifecycle Evidence and Merge-Readiness Gate（FR-106〜FR-116）

- FR-106: PR creation, edit, ready, Deliver, future merge, and merge-watch paths must create or update a PR Lifecycle Evidence Record in the trusted repo-scoped store, binding PR number, owners, execution/evidence ids, head SHA, base/merge-base snapshot, owner revisions, CI/check rollup, review state, verification ids, timestamps, and PR body evidence hash
- FR-107: `pr.create`, `pr.edit`, `pr.ready`, Deliver/auto-merge handoff, future `pr.merge`, and merge-watch tick must run a Merge-Readiness Gate that compares current GitHub PR state with the trusted lifecycle record before mutating PR state
- FR-108: PR head SHA, diff fingerprint, or head branch force-push drift invalidates Ready Evidence Lease and all HEAD-bound verification evidence. Current evidence must be regenerated for the new HEAD
- FR-109: Base branch advance, merge-base change, mergeability conflict, or target branch change invalidates local verification unless trusted evidence explicitly covers the current merge context
- FR-110: CI/check rollup must be current, non-vacuous, and success for all required checks before Ready/merge. Vacuous green blocks
- FR-111: Review state must be part of Merge-Readiness Gate. Requested changes, missing required approvals, unresolved actionable review threads, stale review, or unknown state block Ready/merge
- FR-112: Owner artifact revision and Remote Owner Freshness gates continue after PR creation and Ready transition
- FR-113: Stale detected after Ready must produce a Visible Merge Blocker where possible: Draft conversion when safe, `DO NOT MERGE` title marker, blocking comment/status/check, and Board diagnostic
- FR-114: PR body evidence metadata is advisory and tamper-checked against the trusted store. Missing, edited, duplicated, or inconsistent metadata cannot satisfy gates
- FR-115: Repeated attempts to Ready/merge against PR lifecycle drift or to rely on PR body prose as evidence must feed self-improvement capture with stable dedupe
- FR-116: E2E/managed lifecycle coverage must include the PR create → Ready → new push → stale visible blocker → reverify → Ready again → base advance → CI fail/pending → review requested-changes → owner drift → metadata tamper → final Ready/merge block/pass matrix

### Protected Transport and Mutation Sink Control（FR-117〜FR-126）

- FR-117: gwt must classify GitHub/SCM mutation sinks across `gh`, `gh api`, `curl`/HTTP clients, `hub`, `git push`, GraphQL mutations, REST endpoints, and known helper scripts, distinguishing read-only operations from mutation sinks
- FR-118: Mutation sinks that affect gwt-owned Issue/SPEC/PR/branch/release/check/protection state must require a current Authorized Transport Intent issued by the control plane. No generic Bash command may satisfy gates by mutating remote state directly
- FR-119: Authorized Transport Intent must bind operation kind, owners, PR/issue/ref, expected HEAD/base/owner revision, allowed command shape or wrapper identity, writer session, expiry, single-use nonce, and post-readback requirements
- FR-120: Approved transport wrappers must issue and consume intents, run the mutation, then perform remote readback before reporting success
- FR-121: `gh pr merge`／auto-merge enablement, direct merge, protected/default branch push, force push, tag push, branch delete, check/status mutation, branch protection mutation, and repository content mutation must be denied by default outside trusted wrappers
- FR-122: `git push` policy must be ref-aware. Default branch, protected branch, force, delete, and tag pushes require stronger explicit intents and server-side backstop verification
- FR-123: Server-side backstop checks must cover branch protection/rulesets, required checks, restricted merge/direct-push rights, token scope, and auditability for autonomous/high-risk flows. If local hooks cannot prove enforcement, final gates fail closed or require human/admin setup
- FR-124: Mixed-version or missed PreToolUse blocks must be repaired by remote readback. Gates must detect unexpected remote mutation and mark evidence stale/tampered
- FR-125: Out-of-band mutation denials and detected remote mutation drift must provide recovery guidance to the canonical JSON operation or gwt transport wrapper
- FR-126: Repeated out-of-band mutation attempts and related abuse must feed self-improvement capture with stable dedupe and Board-visible diagnostics

### Gate Decision Records and Gate Doctor（FR-127〜FR-137）

- FR-127: Every #3248 gate must emit or persist a Gate Decision Record for block/deny/stale/conflict/unknown/bypass outcomes, including gate id, owner/session, operation, expected/current state, evidence refs, decision, recovery actions, diagnostic refs, and timing
- FR-128: All gate surfaces must render actionable messages from the Gate Decision Record. Free-form prose without machine-readable recovery actions is insufficient
- FR-129: A Gate Doctor JSON operation must aggregate current Gate Decision Records for repo/session/owner/PR and output a Recovery Action Plan. It must integrate with #1935 hook health/doctor surfaces
- FR-130: Recovery Action Plans must be typed and executable where possible: `execution.refresh_owner_context`, `gwt-verify --mode full`, `gwt-verify --mode pre-pr`, owner backfill/repair, store repair, user verification request, PR draft/blocker repair, transport intent refresh, or needs-human/blocked reporting
- FR-131: Repeated identical gate denials without state progress must be coalesced, counted, Board-visible at a useful milestone, and routed to self-improvement capture with stable dedupe
- FR-132: Hook hot paths must obey Gate Performance Budget. They must not perform unbounded remote calls, heavy index repair, large log scans, synchronous GUI fanout, or repeated store migrations in hot paths
- FR-133: Gate diagnostics and status fanout must be quiet-by-default. Failed/suspicious states remain observable with enough detail for repair
- FR-134: Enforcement modes must be explicit, auditable, and safe. Final accepted evidence/completion/Ready/merge/trusted mutation gates for producing work must fail closed when required evidence is absent or stale
- FR-135: Break-glass overrides must be typed, human-attributed where applicable, audited, time-limited, and unable to mark work complete, accept verification, Ready/merge PRs, or bless untrusted remote mutation
- FR-136: Mixed-version hook/binary/schema states must surface skew and repair commands through Gate Doctor and hook health. Missing enforcement cannot be reported as healthy
- FR-137: E2E/managed lifecycle coverage must include block diagnostics, gate doctor output, recovery plan execution, repeated denial coalescing, break-glass limits, observe/warn rollout behavior, mixed-version repair, and hook performance budget assertions

### Prompt-to-Action Obligation and Evidence Settlement（FR-138〜FR-150）

- FR-138: gwt must add Action Obligation Records in the repo/worktree-scoped control state for user prompts, Action Bundles, assistant commitments, and Gate Recovery Action Plans
- FR-139: `UserPromptSubmit` handling must classify prompts into typed obligations such as `issue_update_required`, `spec_update_required`, `execution_required`, `verification_required`, `pr_required`, `recovery_required`, `status_response`, or `question_answered`. A blanket dirty marker is insufficient by itself
- FR-140: Successful canonical actions must emit Action Evidence Records. Board posts and natural-language answers are coordination evidence only
- FR-141: Stop and completion gates must reconcile open obligations against Action Evidence Records. Natural-language final answers, PR body prose, Board posts, or handwritten summaries must not settle producing obligations
- FR-142: Stop handling must perform a bounded assistant commitment scan when a transcript path is available. Promissory Answer patterns create or validate obligations and block when required evidence is missing, stale, failed, or mismatched
- FR-143: Failed, partial, stale, cross-owner, cross-session, or wrong-revision evidence must not settle obligations. Settlement failures must produce Gate Decision Records and recovery actions
- FR-144: Non-producing question/status prompts may be closed by typed `status_response`／`question_answered` records only when no producing action is requested or promised
- FR-145: Action Bundles and Intake handoff must carry unresolved producing obligations into the Primary Execution Owner launch context
- FR-146: Execution completion and PR handoff must reject open producing obligations unless they are settled by trusted evidence or explicitly deferred/blocked with machine-readable owner, reason, and next action
- FR-147: Gate Doctor Recovery Action Plans must create recovery obligations, and recovery operations must emit settlement evidence
- FR-148: Transcript-derived obligation detection must obey privacy and performance budgets: bounded latest-turn scan, no full transcript persistence, digest/excerpt-only diagnostics
- FR-149: Repeated answer-only, promissory-without-evidence, stale obligation, failed settlement, or overbroad classifier blocks must feed self-improvement capture with stable dedupe and Board-visible diagnostics
- FR-150: E2E/managed lifecycle coverage must prove prompt-to-action obligation creation, non-producing answer pass, promissory answer block, successful evidence settlement, failed/partial action non-settlement, cross-lane Action Bundle propagation, Gate Doctor recovery settlement, and final completion/PR rejection for open obligations

### User Directive Epochs and Phase Delivery Contracts（FR-151〜FR-170）

- FR-151: gwt must add User Directive Records and Directive Epochs, and bind Action Obligations, Action Bundles, Recovery Action Plans, Execution Control Records, Verification Evidence, PR Lifecycle Evidence, and accepted completion evidence to the active epoch
- FR-152: Classifiers must recognize cancel, withdraw, pause, replace, ignore-previous, scope-shrink, scope-expand, split-follow-up, and priority-change directives
- FR-153: Action Obligation settlement must support `cancelled`, `superseded`, `scope_update_required`, and `needs-human-conflict` states
- FR-154: Source Precedence Gate must define conflict handling between explicit user directives, safety gates, Intake artifacts, Issue Monitor, autonomous monitor, and agent prose. Ambiguous contradictions fail closed as `needs-human`
- FR-155: Action Bundles and Recovery Action Plans must carry Directive Leases bound to directive epoch, owner revision, gate decision id, phase slice, expiry, and required readback
- FR-156: Execution Control Records must support `paused_by_user`, `cancelled_by_user`, `scope_update_required`, and `directive_conflict` states. All gates must respect them
- FR-157: Final gates must validate that all accepted evidence belongs to the current active directive epoch and phase contract
- FR-158: #3248 must use Phase Delivery Contracts for P7A/P7B/P8/P9/P10/P11 or successor slices. A phase can be Ready only when its own required tasks/tests/E2E and prerequisite phase contracts are satisfied
- FR-159: Each phase contract must state Ready vs Draft-only behavior. If enforcement gate prerequisites are not yet implemented, high-risk flows remain blocked or Draft-only
- FR-160: gwt-plan-spec／launch context must provide a traceability map from active acceptance scenarios and FRs to tasks, tests, E2E artifacts, and related-owner classifications. Missing traceability blocks Execution launch or completion
- FR-161: `gwt-plan-spec`, Execution launch, and Issue Monitor must create Artifact Operability Records for oversized owners
- FR-162: Execution launch for #3248 must require a valid `phase_slice`, active Phase Delivery Contract, traceability map, related-owner classification, and expected artifact hashes
- FR-163: Execution launch must pass a compact Phase Launch Packet rather than full oversized sections by default
- FR-164: `issue.spec.edit`, `issue.spec.section`, `issue.spec.read`, `gwt-plan-spec`, launch materialization, completion, and PR gates must reject stale expected hashes or failed split integrity before using or mutating a section
- FR-165: Oversized section writes must fail closed unless guarded by an Oversize Write Guard with supported split transport, post-write readback, split manifest/integrity verification, and repair diagnostics
- FR-166: Phase matrix and launch context must distinguish phase-local E2E evidence from full lifecycle completion
- FR-167: P7A completion claims must be restricted to intake artifact gate runtime behavior, #3164 capture helper, single-primary launch context, and evidence reporting. Mechanical completion/PR enforcement must not be claimed unless P8/P10 slices are included and satisfied
- FR-168: FR-138..FR-150 typed obligations supersede FR-016 coarse dirty-marker behavior once implemented. Before that, FR-016 must apply only to curation/producing prompts, not pure status/question prompts
- FR-169: Board/PR/final handoff for large SPEC owners must be inspectable as both human text and JSON, showing packet id, owner revision, section hashes, split refs, omitted oversized content, phase-local coverage, and exact recovery/readback commands
- FR-170: Repeated oversized write failures, split integrity failures, full-section launch attempts, stale cache readbacks, reviewer-uninspectable handoffs, or phase-slice-less launches must feed self-improvement capture with stable dedupe

### Independent Intake Inspection（FR-171〜FR-178）

- FR-171: Intake workflows that create/update Issue/SPEC/plan/tasks or produce Execution-driving Action Bundles must create an Intake Inspection Snapshot before final completion
- FR-172: gwt must support Independent Intake Inspection as a first-class required step. The default path should use bounded subagent review when available; fallback paths must still produce independent review evidence or a typed waiver
- FR-173: Inspection reviewers must be read-only by contract. Tooling must prevent or reject Issue/spec edits, Board posts, git mutations, PR operations, Work updates, and implementation changes from inspection agents
- FR-174: Inspection findings must be structured with severity, section, AS/FR/task refs, risk category, explanation, and proposed fix or disposition
- FR-175: Intake completion must require a Finding Disposition Ledger. Critical findings may close only with accepted artifact updates and readback evidence, or an explicit deferred/blocked owner with user-visible rationale
- FR-176: Inspection status and unresolved finding summaries must be included in Phase Launch Packets, Action Bundles, Board handoffs, and Gate Doctor output for the affected owner
- FR-177: Inspection waiver must be typed, audited, time-limited, and user-visible. Waivers cannot create pass evidence for high-risk changes
- FR-178: Repeated missing inspection, ignored critical finding, answer-only disposition, stale snapshot review, or unjustified waiver must feed self-improvement capture and Stop/completion blocking with stable dedupe

### Forced Skip Permission Launch Contract（FR-179〜FR-187）

- FR-179: Execution Control Record must store the Permission Mode Decision for the launch: provider, source profile id, skip permission forced/effective, provider support result, custom skip args/config overlay, policy reason, timestamp, and any unsupported/dropped-flag diagnostic
- FR-180: Execution launch materialization must force `skip_permissions=true` and run Execution Permission Readiness before prompt injection. If the provider/custom agent cannot express skip permissions or the generated command/config drops the skip flag, launch must fail closed with a Gate Decision Record and concrete recovery action
- FR-181: Start Work, Issue Monitor, `gwt-build-spec`, and `gwt-fix-issue` must use the same permission-readiness validator. No launch path may honor values that disable `skip_permissions` for linked producing-work Execution
- FR-182: Provider support must be explicit and tested. Custom agents must either provide `skip_permissions_args`／supported overlay metadata or be classified as unsupported for Execution launch
- FR-183: gwt must not expose or accept a skip-less interactive permission mode for linked producing-work Execution sessions. A provider permission prompt after launch is a regression, not an accepted waiting state
- FR-184: Enabling skip permissions satisfies only provider tool-permission continuity. It must not be treated as permission to bypass Issue/SPEC owner gates, user verification, PR review, CI, transport authorization, or branch protection
- FR-185: Permission-readiness blocks and prompt-stop detections must surface through Gate Decision Records, Issue Monitor inbox/status, action logs, and Gate Doctor with a recovery plan
- FR-186: Repeated hidden permission-prompt stops, dropped skip flags, unsupported provider launches, or agent claims of completion after a permission prompt stop must feed `issue-spec-workflow` self-improvement capture with stable dedupe
- FR-187: Phase Launch Packets and #3165 Issue Monitor status must include permission readiness summary

### Artifact Lint and Inspection Evidence（FR-188〜FR-193）

- FR-188: gwt は決定論 artifact lint を提供しなければならない。チェックは FR/AS/T 番号の連続性と重複、Traceability 表と FR 定義の相互整合、Amendment が参照する supersede 対象へのインライン注記の有無、section マーカーと roundtrip 健全性を含む。lint は Intake Inspection Snapshot 確定の前段で必須実行され、結果は snapshot に記録される
- FR-189: Independent Intake Inspection の reviewer checklist は supersede インライン注記の確認、cross-SPEC 矛盾の検索 evidence、GitHub 実体 readback evidence、specced-but-unwired の検証（production call site の grep evidence）を含まなければならない
- FR-190: Intake の完了 evidence は GitHub 実体 readback を必須とする。ローカル cache の再読だけでは不十分とし、bypass 経路で書き込んだ場合は適用後の pull + 検証を省略してはならない
- FR-191: managed hook が block を返す際、gwt は block 理由を query に work-notes memory と open gwt Issue を検索し、上位ヒットの見出し・Issue 番号・回避策要約を deny 出力末尾の「Known workarounds」節として同梱しなければならない。検索は fail-open とし、deny 応答への追加遅延に明示的な上限を設ける
- FR-192: deny 出力の recovery 案内は LaneProfile を参照し、当該 lane で実際に実行可能な操作のみを提示しなければならない（lane 廃止後は session 種別ごとの到達可能性として読み替える）
- FR-193: 同一 signature の block が反復し self-improvement capture が candidate を保持している場合、後続の同一 signature deny 出力には当該 candidate の sanitized summary と occurrence 回数を同梱しなければならない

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
- FR-233: Every required or recommended User Verification handoff must begin with the prepared route（原典は文の途中で次節へ続く）
- FR-234: Work Purpose and requesting agent/session must distinguish agents
- FR-235: The four-step build → launch → navigate → observe route must use the prepared route contract
- FR-236: Expected, Edge, and Regression manual checks must each use an independent verification classification
- FR-237: A Manual Feasibility Gate must exclude checks that the prepared environment cannot execute
- FR-238: Canonical and materialized Claude/Codex `gwt-verify` assets must maintain parity
- FR-239: Launch classification must use cached owner state plus a local source-surface/base containment check. Closed + zero-source-surface defaults to Inspection; ambiguity fails to Inspection rather than producing work
- FR-240: The UI and launch API must expose an explicit follow-up intent. Only that intent may create a fresh same-owner generation for a delivered owner, and it must not mutate GitHub Issue state
- FR-241: `execution.no_action` must be a typed, idempotent, session/binding-authorized terminal outcome with a non-empty reason, machine-proven zero source surface, immutable predecessor hash, exact provisional assignment cleanup, and machine-local trusted persistence
- FR-242: A side-effect-free Host contract preflight must complete before genesis/successor generation, Session execution binding, Work projection, capability issuance, or obligation creation
- FR-243: Stop, action-obligation, verification, and PR gates must recognize trusted No Action as a successful non-delivery terminal outcome while continuing to refuse PR mutation and completion claims for Blocked, ambiguous, foreign, dirty, or changed-surface executions
- FR-244: Every new or changed blocking gate must define all four merge-acceptance elements: an agent-reachable recovery operation, diagnostic visibility, a positive test for the invalid state, and a false-positive negative test for legitimate work
- FR-245: Planning and verification guidance must treat a missing Blocking Gate Acceptance Bundle element as a quality-gate failure. A PR containing such a gate must not become Ready or merge until all four elements have evidence
- FR-246: Warning-only diagnostics are not blocking gates. They must remain non-blocking unless changed to deny progress
- FR-247: Participating operations must preserve their local outcome and may add only governance metadata. A central operation/outcome registry, central recovery engine, or universal governance store is forbidden
- FR-248: Effect classification must distinguish Observe, Reversible, and Protected. Ready, merge, release, verified completion, authority/integrity/managed identity, destructive/irreversible mutation, append-only external messaging, and review resolution are Protected
- FR-249: Cause classification must distinguish structural/transient governance failure, external wait, not-ready, authority, integrity, managed identity, and domain-invalid
- FR-250: Suspendible soft obligations must suspend on first structural failure or third consecutive identical transient fingerprint. Authority, integrity, managed identity, destructive/irreversible effect, and protected evidence must never suspend
- FR-251: Stop must use typed findings and a two-phase evaluation/commit contract. First-block return is not acceptance-compliant
- FR-252: Semantic classification must resolve target repository, operation, and effect. Initial rollout is observation-only and may not create a new protected deny. Shell analysis is never final authorization
- FR-253: Protected transport must use an exact single-use Authorized Transport Intent after canonical authority/readiness checks. Writer, consumer, readback, and classifier-driven protected enforcement must activate together
- FR-254: Work receipt authentication must reuse the authoritative execution-generation ledger contract. It must not rewrite historical receipt bindings
- FR-255: `work_event_receipt_matches_current_generation` and every Work settlement mutation gate must consume the same authentication decision
- FR-256: Prompt obligation classification may reinterpret only the exact ambiguous continuation prompt in an integrity-valid Completed generation. All other prompts retain their existing classification
- FR-257: `build.abort` は、active build state と exact same-session／same-owner の terminal Blocked Execution を証明できる場合に限り、current Active binding を要求せず canonical Discard terminalization を実行できなければならない。foreign／stale／corrupt／Completed は許可しない
- FR-258: `build.complete` の current binding、fresh verification、Work receipt、obligation gate は一切緩和してはならない
- FR-259: `execution.status` は same-session の active build state が terminal Blocked と併存する場合のみ `build.abort` を `available_recoveries` に追加しなければならない
- FR-260: canonical `gwt-execute` guidance は、実装不能時に build lifecycle が active なら `build.abort` を先に実行し、その後 `execution.blocked` で settle する順序を規定しなければならない
- FR-261: canonical `pr.create` は non-Release の `draft:false`（省略 default を含む）を external mutation 前に拒否し、Draft create と review convergence の recovery path を machine-readable envelope に含めなければならない
- FR-262: Release PR exemption は exact `base=main`／`head=develop` の create に限定し、既存 Release PR gate と挙動を変更してはならない
- FR-263: canonical `pr.ready` は GitHub Reviews API と reviewThreads API の current readback を行い、submitted CodeRabbit review の欠落または unresolved thread の存在を fail-closed で拒否しなければならない
- FR-264: review preflight の API/parse failure、unknown author、または不完全 record は pass にしてはならない。拒否時は Ready transport と PR obligation settlement を実行しない
- FR-265: `gwt-manage-pr` の SKILL.md、references、`gwt-execute` は、通常 PR を常に Draft 作成し、CI/CodeRabbit review/thread 対応後に担当 agent が `pr.ready` を実行する手順へ更新しなければならない
- FR-266: canonical coordination guidance の英語版、日本語版、hook reminder/generated guidance の三つの注入 surface は新しい terminal delivery 順序を共有し、materialized Claude/Codex assets と parity を維持しなければならない
- FR-267: 回帰テストは non-draft create refusal、Release create pass-through、CodeRabbit missing refusal、unresolved thread refusal、resolved/completed positive path、no-transport/no-settlement negative path、JSON envelope、managed asset parity を固定しなければならない

### Issue #4237 系列

- FR-4237-001: Both launch kinds identify Issue Monitor as the source
- FR-4237-002: verify.run and pr.create／pr.edit／pr.ready reject autonomous 経路に属さない値（原典の文脈では monitor 未署名の verification result）を拒否する
- FR-4237-003: Explain the rejected value, current route, and retry operation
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
