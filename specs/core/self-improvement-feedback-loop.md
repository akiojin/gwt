---
id: self-improvement-feedback-loop
title: Self-Improvement Feedback Loop（自己改善ループ）
area: core
version: 4
revision: 1
status: retired
depends_on: []
issues:
  - 3164
supersedes_issues:
  - 3164
---

# Self-Improvement Feedback Loop（自己改善ループ）

> 転記注記: 原典は Issue #3164 のコメント格納型 SPEC（spec=コメント ID 4898984616、2026-07-07 投稿・2026-09-05 最終更新。原典の文面は英語と日本語が混在し、原文の言語のまま転記した）。FR は原典 ID を保持する（FR-001〜FR-018、FR-025〜FR-042 の 36 件。FR-019〜FR-024 の定義は原典に存在しない）。受け入れ基準は、原典の Acceptance Scenarios AS-1〜AS-7 を AC-001〜AC-007 へ、成功基準 SC-001〜SC-015 を AC-008〜AC-022 へ、AS-8〜AS-10 を AC-023〜AC-025 へ、AS-14〜AS-26 を AC-026〜AC-038 へ、SC-016〜SC-017 を AC-039〜AC-040 へ、AS-27〜AS-29 を AC-041〜AC-043 へ、Retirement Addendum の AC-R1〜AC-R8 を AC-044〜AC-051 へ対応づけた（原典のチェック欄は持ち越さない。チェック欄を持つのは AC-R1〜AC-R8 だけで、現在の原典では 8 件とも未チェック）。原典に独立した非機能要件の節はないため「なし」と明記する。**状態注記**: 2026-09-05 の Retirement Addendum（ユーザー裁定）により improvement subsystem の削除と人手 intake への一本化が決定し、SC-005〜SC-015 および 2026-07-07／07-13／07-29 の各 Addendum が定める capture／eligibility／Owner Resolution／Owner Projection／direct Stop の全要件、FR-025／FR-039 の producer registry と `managed-hook.failure` producer binding が失効した。本ファイルは履歴として保持する retired 仕様で、Retirement Addendum の受け入れ基準は AC-044〜AC-051 である。Issue は 2026-09-06 に completed で close された。**原典欠落注記**: 2026-07-07 Addendum の FR-018 は、原典コメントの本文に切り詰めの印（`…1046 tokens truncated…`）が入っており、FR-018 の後半から Addendum 末尾の owner 記述の途中までが欠落している。FR-019〜FR-024 と AS-11〜AS-13 の定義はこの欠落範囲にあり、原典に存在しない（他の箇所からの参照のみ）。欠落はそのまま記録し、復元しない。

## 目的と対象範囲

gwt は複数エージェントを使ってアプリケーション開発を進めるための orchestration software であり、gwt 自身の開発でもスキル、managed guidance、AGENTS.md、hook、Issue/SPEC workflow が実行品質を左右する。現在は `memory.add` による再発防止メモ、`gwt-search` による過去 memory / SPEC / Issue 検索、各 skill の Stop hook が存在するが、失敗から改善候補を構造化して Inbox に集め、gwt 側の通常 Issue に昇格する導線は分断されている。

ユーザーが求めているのは、gwt 開発中のエージェント失敗、レビュー指摘、ユーザー修正、runtime / hook / verification の問題から、見落としなく gwt 改善提案へつなげるフィードバックループである。特に、失敗原因がスキルや AGENTS.md などの agent-facing contract にある場合は、実装者がその場で記憶に頼って修正を提案するだけでは不十分であり、再現証拠、分類、対象 artifact、公開可能な要約を持つ改善候補として管理される必要がある。

また、gwt で他プロジェクトを開発している最中に gwt 側の問題が発生した場合、その問題は target project の Issue ではなく `akiojin/gwt` の通常 Issue として登録されるべきである。ただし target project のリポジトリ名、パス、ログ、コード断片、機密情報が public Issue に混入すると利用者の信頼を損なうため、v1 では sanitized public Issue と local-only evidence を分離する。

この SPEC は、既存の SPEC #1935（managed skills / hooks）、SPEC #2805（memory / lessons search）、SPEC #2784（safe SPEC registration）、SPEC #1938（GitHub Issue/PR UI）、SPEC #2018（Board）、SPEC #1942（gwtd JSON operation）を土台に、自己改善候補の domain と operation surface を追加する。v1 は自動コード変更や自動 PR ではなく、Evidence-gated な候補 capture、repo-scoped な候補管理、既存 owner の自動解決、通常 Issue の無人作成、例外監査用 Improvement Inbox、高確度 contract violation の fail-closed Stop-block に絞る。

2026-06-24 amendment: High-confidence self-improvement Stop-block is a gwt repository development feature, not a generic gwt Managed Hooks behavior for target projects. The hard Stop-block is invoked through repo-local direct hook config (`.codex/hooks.json`, `.claude/settings.json`, and gwt-repo-gated provider hook assets) that calls `gwtd hook gwt-self-improvement-stop`; the shared `gwtd hook event Stop` dispatcher must not run this check. In non-`akiojin/gwt` repositories the direct hook command is no-op, and provider assets must not include the self-improvement hook name.

原典の Current Baseline (2026-08-07):

- This SPEC owns the candidate store, typed eligibility, authoritative owner resolver, Owner Projection, direct Stop behavior, and public improvement contract.
- Producer ownership is #3393, execution lifecycle is #3248, and queue/priority mechanics are #3165; those concerns must not be reimplemented here.
- Active scope is remaining UI/guidance/E2E/final verification. T-975/T-976 are implemented, and T-968 has strong implementation evidence that must be reconciled rather than relaunched.

## 対象外

原典の Out of Scope (v1):

- Improvement Candidate から skill、AGENTS.md、README、source code、PR を自動編集・自動作成すること。
- GitHub SPEC の normative `spec` / `plan` / `tasks` section を自動編集すること。既存 SPEC への無人 mutation は sanitized occurrence comment / metadata update に限定する。
- public Issue に target project の private repository name、raw path、full transcript、secret、長いログ、コード断片を自動掲載すること。
- background triage agent や常駐 AI reviewer を起動して候補分析を代行させること。同期的で deterministic な Owner Resolution は対象内とする。
- SNS、外部Web、他リポジトリのIssueなど、明示的な gwt runtime / agent / review / user correction 以外の外部入力を収集すること。
- gwt-caused かどうか不明な target project アプリケーションバグを自動で `akiojin/gwt` Issue 化すること。
- unattended path で `force` を使い、search、privacy、auth、owner ambiguity gate を迂回すること。
- 既存の memory.add を置き換えること。memory は再発防止の学習ログとして維持し、Improvement Candidate は actionable work intake として分離する。

## 用語

- **Improvement Candidate**: gwt の改善が必要かもしれない事象を、source、target artifact、confidence、typed evidence、privacy state、fingerprint、lifecycle state とともに保存したローカル記録。
- **Gwt-Caused Problem**: target project の実装不備ではなく、gwt の hook、launch、skill、index、verification、coordination、Issue/SPEC workflow の契約違反が原因で発生した問題。
- **Contract Violation**: gwt が agent や user に明示した運用契約、JSON operation contract、managed guidance、skill workflow、verification gate と実際の挙動が一致しない状態。
- **Improvement Inbox**: Improvement Candidate を一覧、確認、dismiss、Issue 昇格できる gwt 内の operator surface。
- **Sanitized Public Issue**: `akiojin/gwt` に作成される通常 Issue であり、target project の秘密情報を含まず、gwt 側の問題、再現概要、redacted evidence digest、candidate ID を記載する。
- **Local Evidence**: public Issue には載せない raw path、transcript excerpt、logs、target project hints を user machine の gwt storage に保持する証拠。
- **High-Confidence Stop-block**: gwt contract violation の確度が高く、作業継続で同じ失敗や危険な公開を起こす可能性がある場合に、gwt repo 専用の direct Stop hook が候補登録と user-visible next action を強制する状態。target project の gwt Managed Hooks では発火しない。
- **Typed Failure Evidence**: gwt-owned gate / hook / operation が発行する `contract_id`、`failure_code`、source event id、session id、artifact、sanitized digest を持つ機械判定可能な証拠。
- **Improvement Fingerprint**: subsystem、contract id、normalized failure code、target artifact から作る repo-scoped identity。自由文 summary は正本 identity に使わない。
- **Distinct Occurrence**: source store ごとに生成する random 256-bit Source Scope Nonce、trusted gwt producer、producer event/session id から作る opaque occurrence key により一意に数える発生。Nonce は repo slug/path から導出せず、caller-supplied arbitrary id は unattended eligibility に使わない。同一 source の Stop retry/event replay は 1 件、別 source は同じ producer id でも別 occurrence になる。
- **Durable Owner**: 実装、検証、完了を追跡する GitHub の既存 Issue / SPEC または新規 plain Issue。MemoryEntry と Improvement Candidate は Durable Owner の代用ではない。
- **Owner Resolution**: fresh Issue/SPEC search、fingerprint 照合、routing、privacy validation を行い、既存 owner の link/update または新規 plain Issue 作成を冪等に確定する処理。
- **Fail-Closed Promotion**: pre-mutation の search、privacy、auth、routing、owner ambiguity を証明できない場合は public mutation を行わず `blocked(reason)` にし、request 送信後の response/readback 不確実性は追加 mutation を止めて `remote-outcome-unknown` にすること。
- **Authoritative Owner Corpus**: `akiojin/gwt` の plain Issue と SPEC を open/closed とも全ページ取得した remote snapshot。semantic index は候補提示に使えるが、owner が 0 件である証明には使わない。
- **Remote Outcome Unknown**: create/update request を送信した後に response/readback が失敗し、remote mutation の有無を確定できない状態。追加 mutation を止め、fingerprint marker の authoritative 再検索だけで採用または再試行を決める。
- **Owner Projection**: source project の raw candidate を公開せず、upstream owner、fingerprint、sanitized occurrence count、last-seen、resolution status だけを upstream repo 単位で集約する machine-local owner-binding SOT。source store の成功スナップショットはこの正本から修復できる。
- **Resolution Budget**: Owner Resolution に適用する connect/total deadline。通常の capture/`improvement.resolve` は complete corpus refresh 用に最大 120 秒、direct Stop は最大 15 秒の strict budget を使う。期限切れは成功扱いせず、typed blocked reason として再試行可能にする。

## 振る舞い

### Primary User Story

gwt を開発・利用するユーザーとして、エージェント失敗、レビュー指摘、ユーザー修正、hook/runtime/verification の不整合から gwt 改善候補が自動で収集され、gwt 側の通常 Issue に安全に昇格できるようにしたい。これにより、利用者側や開発者側の見落としを減らし、スキルや AGENTS.md を含む gwt の agent-facing contract を継続的に改善できる。

### 2026-07-07 Addendum: Workflow Failure Auto-Capture

既存の self-improvement Stop hook は「高確度の未処理 Improvement Candidate が既に存在する場合」に completion を block する。一方で、今回の intake workflow failure のように、agent が Issue/SPEC 更新を怠った時点では candidate がまだ存在しないため、自己改善ループが始まらない。これは `memory.add` reminder だけでは不十分であり、gwt contract violation を検出した gate が candidate capture まで行う必要がある。

- **gwt 利用者 / 保守者** として、agent が明示された workflow contract に違反した場合、その場の注意だけで終わらず、Improvement Inbox に重複排除された改善候補として残ってほしい。
- **Intake agent** として、Issue/SPEC artifact gate に失敗した場合、同じ失敗が繰り返されないよう gwt 側の改善候補が自動 capture されることを期待する。

### 2026-07-13 Addendum: Evidence-Gated Unattended Durable Owner Resolution（決定と代替案）

- **案 A: high confidence をすべて即時 Issue 化**: 最短だが、自由文判定、private evidence、semantic duplicate、並行 create を安全に扱えないため不採用。
- **案 B: Evidence-gated synchronous Owner Resolution（採用）**: deterministic な typed violation は 1 distinct occurrence、agent interpretation は同じ fingerprint の 2 distinct sessions で eligible とし、fresh owner search と privacy validation を通過した場合だけ無人 mutation する。daemon を増やさず、失敗は fail-closed にできるため最小で保守しやすい。
- **案 C: 定期 batch triage daemon**: clustering には有利だが、blocker の durable owner 化が遅れ、常駐 process と新しい運用面を増やすため v1 では不採用。

### 2026-07-29 Addendum: `managed-hook.failure` Producer Boundary

The production `managed-hook.failure` producer introduced by SPEC #3393 is a registered consumer of FR-025 eligibility and FR-039 producer-registry contracts. It is not an implementation or extension of FR-036. FR-036 remains limited to the historical #3284 multipart-writer and #3248 P7A bootstrap sequencing boundary.

This amendment registers no transcript scanner and creates no new owner-resolution path. It only binds the SPEC #3393 managed-hook producer to the already delivered #3164 typed evidence, registry, eligibility, storage, and bounded resolution contracts.

### 2026-09-05 Addendum: Retirement — subsystem 削除と人手 intake への置換

ユーザー裁定（2026-09-05）: Self-Improve は gwt のプロダクト機能ではなく akiojin/gwt の開発ループ専用の仕組みであり、**機能としては持たない**。improvement subsystem（`crates/gwt/src/cli/improvement{,_contract,_owner,_store}.rs` 25,249 行、`gwt_self_improvement_stop` hook、GUI Improvement Inbox、`improvement.*` JSON operation 6 種）を削除し、intake は **実装 agent → Board で PM へ報告 → PM が `gwt-register-issue` で起票** という既存の人手経路に一本化する。

根拠:

- upstream が `akiojin/gwt` にハードコードされており、他プロジェクトのユーザーには使えない。にもかかわらず 25k 行・GUI プリセット・JSON operation が全ユーザーに配布されていた。
- hook 側の配布は既に gwt 限定（`provider_hooks.rs` の `is_gwt_repository` と committed hook）だったため、残っていたのは配布境界の問題のみ。
- 自動捕捉が担う「捕捉 → 重複排除 → owner 解決 → 起票」は PM が AGENTS.md の規範に従って人手で行っている仕事と同一であり、判断を伴う分だけ人手経路の方が品質が高い（自動起票の誤検知・提案 comment の腐敗が memory に複数記録されている）。

失効する要件:

- SC-005〜SC-015 および 2026-07-07 / 07-13 / 07-29 の各 Addendum が定める capture / eligibility / Owner Resolution / Owner Projection / direct Stop の全要件は失効する。
- FR-025 / FR-039 の producer registry と `managed-hook.failure` producer binding（SPEC #3393）は、対応する consumer が無くなるため失効する。#3393 側に別途記録する。
- `memory.add` は本 SPEC の Out of Scope どおり維持する（置き換えない）。

置換（運用規範）: AGENTS.md「エージェント運用原則」に「gwt 自体の摩擦・機能ギャップは Board で PM に報告し、PM が `gwt-register-issue` で起票する。agent は自分で upstream に Issue を作らない」を 1 行で追記し、operational な本文は `crates/gwt-skills/src/coordination_guidance.rs` に置いて generated `gwt-coordination` SKILL.md へ配信する（AGENTS.md に operational content を複製しない原則）。

## 機能要件

### 基本ループ（2026-07-07 本文）

- FR-001: gwt must define an `ImprovementCandidate` domain model containing id/schema/timestamps, source, target artifact, classification, confidence, typed fingerprint/eligibility, validated lifecycle/blocked reason, distinct and legacy aggregate occurrence metadata, local evidence/provenance, optional Durable Owner, resolution attempt, privacy metadata, and audit records.
- FR-002: gwt must provide a JSON operation `improvement.capture` that validates Typed Failure Evidence, computes the Improvement Fingerprint and distinct occurrence identity, persists the candidate locally, invokes bounded Owner Resolution when eligible, and returns candidate/eligibility/resolution state. Legacy free-form compatibility input remains needs-evidence and cannot authorize unattended mutation.
- FR-003: gwt must provide JSON operations `improvement.list`, `improvement.dismiss`, `improvement.promote_issue`, `improvement.resolve`, and `improvement.link_issue` for Inbox, lifecycle, automatic retry, GitHub Issue promotion, and audited owner selection workflows.
- FR-004: `improvement.promote_issue`, `improvement.resolve`, `improvement.link_issue`, and unattended Owner Resolution must use one shared resolver. Manual linking may select only an `akiojin/gwt` owner from a fresh revision-tagged resolver result, must verify existence/fingerprint/readback, and must record the operator override; it may not accept an unchecked arbitrary repository or URL. No path may bypass search, privacy, auth, ambiguity, or readback gates.
- FR-005: Unattended public Issue bodies generated from Improvement Candidates must use a contract-owned typed template containing expected/observed contract outcome, gwt subsystem, internally computed public evidence digest, candidate id, fingerprint marker, and target artifact. The digest is SHA-256 over a canonical allowlisted typed-evidence projection; caller-provided digest text is not trusted for unattended mutation. Free-form summaries/details, raw target project paths/repository names, secrets, full logs, and code excerpts are never copied into unattended payloads.
- FR-006: Candidate capture must leave raw or sensitive evidence in local gwt storage only and reference it from the candidate record without embedding it in public Issue bodies.
- FR-007: gwt must classify candidate sources at minimum as agent-failure, user-correction, review-feedback, hook-runtime, verification, and manual, and must classify target artifacts at minimum as skill, AGENTS, hook, launch, index, verification, coordination, issue-spec workflow, and unknown.
- FR-008: gwt must treat only allowlisted hook/launch/skill/index/verification/coordination/issue-spec workflow contract violations with sufficient Typed Failure Evidence as unattended-eligible. Ambiguous application-level bugs, external failures, and insufficient evidence remain `needs-evidence` and require explicit review.
- FR-009: gwt must deduplicate candidates by Improvement Fingerprint across worktrees and update distinct occurrence metadata. An exact open Issue or active SPEC is the current owner. An exact closed owner is historical evidence only and must follow the explicit recurrence rule; it must not be silently reopened, updated, or treated as the active owner.
- FR-010: gwt must expose an Improvement Inbox in the gwt UI that lists compatibility-pending, needs-evidence, owner-resolving, auto-linked, auto-created, blocked, remote-outcome-unknown, recurrent, legacy-parked, and dismissed candidates, shows confidence/subsystem/blocked reason, and provides audit, retry, safe owner-selection, dismiss, and open-owner actions where applicable. Manual promote is shown only as an eligible blocked resolver retry; needs-evidence never exposes Create and receives later evidence only through another structured capture.
- FR-011: gwt must publish a concise Board status when a high-confidence candidate is captured, linked/created, or becomes fail-closed so active agents can see the coordination state without reading raw logs.
- FR-012: Stop hook policy must block silent completion only through the gwt repository direct self-improvement Stop hook, and only while an eligible high-confidence candidate is fail-closed without a Durable Owner. Waiting for human promotion is not a valid block reason. The shared gwt Managed Hooks `Stop` dispatcher must not run this self-improvement hard block.
- FR-013: Skill or AGENTS.md self-improvement must be represented as a candidate target and may create/link a Durable Owner automatically; gwt must not automatically edit skill files, AGENTS.md, source files, or open PRs from a candidate without user approval.
- FR-014: Candidate storage and operations must be covered by unit/integration tests for schema validation, dynamic privacy, cross-worktree dedupe, local and cross-machine concurrency, lifecycle/reason transitions, typed public templates, authoritative owner search/routing, post-mutation uncertainty, upstream reconciliation, projection privacy, and honest legacy migration.
- FR-015: UI and hook behavior must be covered by focused tests and backend-connected E2E that verify the Inbox renders automatic/blocked states, cross-worktree candidates are visible, and Stop-block output gives the failed gate and actionable retry path.
- FR-016: gwt repo direct hook config must register `gwtd hook gwt-self-improvement-stop` for Codex and Claude Code without relying on gwt Managed Hooks to invoke the self-improvement hard block.
- FR-017: OpenCode, OpenClaw, and Hermes provider hook assets must include the self-improvement direct Stop hook only when generated inside the `akiojin/gwt` repository and must omit the hook name entirely for non-gwt target projects.

### 2026-07-07 Addendum: Workflow Failure Auto-Capture

- FR-018: gwt must expose an internal helper for hook/policy code to capture high-confidence workflow contract violations through the same validation, sanitization, dedupe, storage, and Board-status path a…1046 tokens truncated…（原典注記: 本 FR は原典の投稿時点で本文中間が欠落しており、原典の文面は上の切り詰めの印で途切れる。欠落箇所には workflow gate 連携と #3248 側 addendum への owner 委譲の記述があったことが残存文から読み取れるが、原文の復元はしない）。FR-019〜FR-024 の定義は原典に存在しない

### 2026-07-13 Addendum: Evidence-Gated Unattended Durable Owner Resolution

- FR-025: Promotion Eligibility must be typed and deterministic. One allowlisted gate-emitted violation with a revision-pinned routing basis is sufficient; interpretive evidence requires structured capture from two distinct sessions with the same fingerprint. Each source store must generate a random 256-bit Source Scope Nonce independent of repo identity; the opaque occurrence key combines that nonce, trusted producer identity, and stable event/session replay key. Unattended capture rejects arbitrary untrusted ids. Same-source event retries and Stop loops do not increase corroboration; different sources never collide solely because producer ids match.（2026-09-05 Retirement で producer registry としては失効）
- FR-026: Candidate storage must live under the source repository's machine-local project directory (`~/.gwt/projects/<repo-hash>/improvements/`) so its worktrees share one store while unrelated repositories remain isolated. All read-modify-write operations must use a cross-process lock and atomic persistence.
- FR-027: Initialization must rescan registered git worktrees and gwt session-recorded worktree paths for legacy `<worktree>/.gwt/improvements/` stores. It must import each source idempotently using a synthetic legacy fingerprint derived from normalized legacy fields, preserve `legacy_occurrence_count` without fabricating events, copy readable evidence into a digest-addressed canonical evidence directory, record missing/malformed/symlink diagnostics, and never delete a source automatically.
- FR-028: Improvement Fingerprint must be derived from typed subsystem, contract id, normalized failure code, target artifact, and contract schema revision. Sanitized summary text and legacy `dedupe_key` may aid search/migration but must not be the canonical identity of new evidence.
- FR-029: Before selecting or creating a Durable Owner, Owner Resolution must refresh an Authoritative Owner Corpus for `akiojin/gwt` by fetching every page of open/closed plain Issues and SPECs through a typed upstream client. A subsequent occurrence update to an already linked owner may use an exact repository-targeted owner fetch/readback. Exact marker and contract mapping are authoritative; semantic search is advisory only. Partial pagination, `EMPTY_CORPUS`, stale generation, auth, rate-limit, parse, or network failure must never be interpreted as zero owners. Advisory semantic-index failure is recorded diagnostically but does not block an otherwise complete authoritative result.
- FR-030: One exact open Issue or active SPEC must be linked after fully paginated comment readback. The resolver ensures at least one immutable sanitized marker per opaque occurrence key and records one logical occurrence in Owner Projection. Because GitHub comment creation has no conditional idempotency key, simultaneous machines may create duplicate physical comments with the same marker; readback deduplicates them logically, records duplicate comment ids for audit, and retries create no further comment. Existing SPEC normative sections must not be auto-edited. A closed exact owner is historical only. `SPEC-GAP`, `SPEC-AMBIGUOUS`, semantic-only matches, or multiple plausible active matches become `blocked(reason:ambiguity)` until safe owner selection or spec clarification.
- FR-031: Normal Owner Resolution may create a normal `akiojin/gwt` Issue only when the Authoritative Owner Corpus proves zero exact active/historical owners and a revision-pinned allowlisted contract registry deterministically yields `IMPLEMENTATION-GAP`. All other zero-owner routing bases become `blocked(reason:routing)`. The Issue must contain a stable hidden fingerprint marker, be read back, and be persisted as canonical. FR-042 is the sole historical-owner regression exception. Unattended flow must never use `force`.
- FR-032: Unattended public title/body/comment/update must be rendered only from typed allowlisted fields and contract-owned templates; free-form summary/details are tainted and are not rendered unattended. The dynamic deny set must include source repository slug/root/worktree paths, current HOME/user, evidence-provided private identifiers, and values from configured credential or environment keys matching secret/token/password/key/auth patterns, in addition to path, URL credential/query, private key, email, and size checks. Preview and actual mutation payload must be byte-equivalent.
- FR-033: Concurrent capture and resolution must be idempotent locally and converge remotely. Local promotion leases protect one machine; immutable occurrence markers avoid lost-update comment patches. Across machines, exact-fingerprint duplicates elect the lowest Issue number as canonical, mark/close the rest as duplicates, and enter `blocked(reason:reconciliation)` with no further create if cleanup cannot be verified.
- FR-034: Candidate state must use validated transitions covering `pending`, `needs-evidence`, `owner-resolving`, `linked`, `created`, `blocked`, `remote-outcome-unknown`, `recurrent`, `parked`, and `dismissed`. For new captures, `pending` is only an in-transaction admission state and settles to `needs-evidence` or `owner-resolving` before persistence/response; stable `pending` remains readable only for legacy compatibility. `parked` is also legacy-read-only: v1 has no park/resume operation, and a new typed capture moves it to `needs-evidence` or `owner-resolving`. `blocked_reason` is a typed enum covering store, search, auth, privacy, ambiguity, routing, create, update, readback, local-commit, timeout, rate-limit, network, parse, and reconciliation, with a typed subcode for empty-corpus/partial-page. Queue/in-progress/verification/resolved projection belongs to downstream SPEC #3165/#3248 P8 and is not fabricated by #3164 v1.
- FR-035: Public JSON capture and `improvement.resolve` use a bounded normal profile with connect timeout no greater than 5 seconds and total timeout no greater than 120 seconds. Internal trusted consumers must pass an allowlisted budget profile: direct gwt-repo Stop and future #3248 managed Stop use strict connect timeout no greater than 3 seconds and total timeout no greater than 15 seconds, persist capture before the attempt, and run at most one attempt. One `ResolutionDeadline` with remaining-time propagation covers auth acquisition, pagination, and every request. Timeout is fail-closed; `needs-evidence`, dismissed/legacy-parked, and verified linked/created candidates do not block.
- FR-036: SPEC #3164 ships the store/resolver foundation and revisioned typed consumer contract first. Issue #3284 then implements the supported multipart writer and adds an executable pre-P7A bootstrap contract plus concrete GREEN tasks/files to SPEC #3248 P7C. SPEC #3248 P7A may not launch until #3284 is complete, the corrected P7C bootstrap ships, current bundled-helper wording is refreshed through supported `issue.spec.edit`, and all affected sections pass remote roundtrip; P7A then emits deterministic intake-gate evidence and invokes the pinned contract. SPEC #3165 later consumes the Owner Projection in its own refreshed phase; SPEC #2805 remains the MemoryEntry owner. None may treat `memory.add` as Durable Owner evidence or bundle unlaunched downstream implementation into #3164.
- FR-037: #3164 verification must include unit, integration, multi-process/multi-machine race fixtures, migration, repo-local direct self-improvement Stop lifecycle, a Rust backend integration test, and a live-backend Playwright E2E using the real WebSocket and Improvement Inbox module. SPEC #3248 separately owns intake completion managed-hook lifecycle, where owner resolution never settles the original Issue/SPEC/No Action obligation.
- FR-038: `gwt-github` and `CliEnv` must expose injected repository-targeted operations for fully paginated Issue/SPEC listing, fully paginated owner comment listing, exact owner fetch/readback, verified release/merged-PR/commit-ancestry lookup for recurrence, immutable occurrence marker creation, Issue creation, and verified duplicate Issue close in `akiojin/gwt`. Owner comment readback must preserve author login, account type, and GitHub `author_association` when present, and must retain nullable/unrecognized actor metadata as explicitly unattributed/unknown rather than failing the complete comment corpus. Such actors can never be upgraded to a trusted marker; missing required comment identity/body/timestamp or malformed transport data remains a typed parse failure. Requested and returned PR numbers, release tags, merge commits, and comparison endpoints must match exactly. A single remaining-deadline value covers lazy auth-token acquisition and every page/request; failures are typed as auth/network/timeout/rate-limit/parse/partial-page. Debug E2E may inject an explicit loopback-only endpoint/token behind a test-mode guard; production/release rejects that override. The target project repository must never be inferred as the mutation destination.
- FR-039: The #3164 producer registry is explicit and revisioned. This foundation ships structured coordination guidance for interpretive `improvement.capture` alongside `memory.add`, rejects unregistered deterministic producers, and uses no transcript keyword heuristic or `memory.add` bridge. Public JSON capture is always interpretive and binds session identity from verified `GWT_SESSION_ID`; caller claims cannot make it deterministic. #3164 does not claim a production deterministic gate: refreshed SPEC #3248 P7A registers and tests the first internal deterministic intake producer after the foundation ships. Future verification/hook producers must register and use the same internal typed service.（2026-09-05 Retirement で失効）
- FR-040: Improvement operation contract version 2 runs inside JSON envelope schema version 1. `improvement.resolve` retries bounded resolution. `improvement.link_issue` v2 accepts candidate id, selected owner number, and resolver revision token only; it verifies freshness, repository, existence, fingerprint/contract compatibility, privacy, and readback, records an audit entry, and rejects arbitrary repository/URL input. Legacy link input returns typed `MIGRATION_REQUIRED` with zero mutation. `improvement.promote_issue` is an eligible-only compatibility alias; `force:true` always returns typed `UNSAFE_FORCE_REMOVED` and is never ignored.
- FR-041: After remote readback, Owner Resolution must commit the verified binding first to an upstream-repository-keyed, sanitized Owner Projection under a cross-process lock. This projection is the machine-local SOT for successful owner bindings and contains only owner identity/state, fingerprint, opaque occurrence key/public marker digest, aggregate count, last-seen, and opaque source-reference digests. Candidate list/retry joins by opaque source reference and repairs a missing/stale source success snapshot; no cross-file atomic write is claimed. Raw candidate fields, target repo identity, and Source Scope Nonce remain in source repo stores. #3164 acceptance uses a revisioned #3165-compatible reader fixture only; actual queue integration waits for separately refreshed SPEC #3165.
- FR-042: Regression creation is separate from FR-031 zero-owner routing. It requires an exact historical owner and exactly one non-conflicting readback-verified resolution marker comment authored by a non-bot GitHub account whose `author_association` is `OWNER`, `MEMBER`, or `COLLABORATOR`. Bots and every other, missing, or unknown association fail closed until explicitly registered by a later contract revision. The marker contains merged PR number/commit, verification timestamp, and first fixed release; the resolver verifies exact PR/release identity, release containment of the merge commit, and timestamp consistency. Occurrence-scoped recurrence evidence must come from a registered recurrence-capable producer, include observed timestamp, and include at least one of installed semantic version or observed build commit. Installed version must be strictly greater than the fixed release; build commit must be a strict descendant of the exact release tag; when both are provided both must pass. Missing, invalid, incomparable, equal/pre-resolution, contradictory, untrusted-actor, or multiple-marker evidence becomes `blocked(reason:ambiguity)` with zero reopen/update/create.

### 2026-07-29 Addendum: 既存要件への追補（原典 Existing requirement amendments。ID の追加なし）

- **FR-025 amendment:** `managed-hook.failure` uses the existing deterministic-one-event and interpretive-two-distinct-session eligibility thresholds. Its stable event/session replay keys feed the existing opaque occurrence and fingerprint rules; Stop retries and same-session interpretive repeats do not increase corroboration.
- **FR-039 amendment:** `managed-hook.failure` is a production registered hook producer using the same revisioned internal typed service required for future verification/hook producers. Registration, contract revision, gate ID, failure code, target artifact, session/event key, and unknown-producer rejection are mandatory; transcript keyword heuristics and a `memory.add` bridge remain forbidden.
- **FR-036 boundary:** FR-036 does not own or authorize this producer, its eligibility, or its Owner Resolution. References from `managed-hook.failure` implementation, tests, or planning must point to FR-025 and FR-039 instead.

## 受け入れ基準

### 基本ループ（原典 AS-1〜AS-7・SC-001〜SC-015）

- AC-001:（原典 AS-1 — Agent failure becomes a local candidate）Given an agent reports a skill/AGENTS.md/hook/verification contract violation with structured evidence, when `improvement.capture` is called, then gwt stores a deduplicated Improvement Candidate with typed identity, local evidence pointer, confidence, target artifact, and eligibility state.
- AC-002:（原典 AS-2 — Target project gwt issue routes upstream）Given a gwt-managed target project hits a gwt-caused contract violation, when automatic owner resolution or manual fallback promotion runs, then gwt links or creates the Durable Owner in `akiojin/gwt`, not in the target project, and every public mutation contains only the typed sanitized projection.
- AC-003:（原典 AS-3 — Low evidence does not create public noise）Given a candidate lacks minimum evidence or confidence, when capture runs, then gwt keeps it in the Improvement Inbox as `needs-evidence` and does not create a public Issue until typed evidence satisfies eligibility; manual action cannot bypass safety gates.
- AC-004:（原典 AS-4 — High confidence blocks only unresolved unsafe state）Given the gwt repository direct self-improvement Stop hook sees an eligible high-confidence candidate, when bounded Owner Resolution remains blocked, then gwt blocks completion with the exact failed gate and retry/remediation action. A candidate that already has a readback-verified Durable Owner does not wait for manual approval. The shared gwt Managed Hooks path in a non-gwt target project still does not run this hard block.
- AC-005:（原典 AS-5 — User can audit and remediate exceptions）Given candidates exist, when the user opens the Improvement Inbox, then the user can inspect automatic/blocked/history states, dismiss `needs-evidence`, retry an eligible blocked resolution, safely select a fresh active owner for ambiguity, and open a verified owner. Later evidence arrives through another structured capture, not an Inbox free-form editor. No UI action can create an owner for an ineligible candidate or override a safety gate.
- AC-006:（原典 AS-6 — Skill and AGENTS.md fixes are proposed, not auto-mutated）Given the target artifact is a skill or AGENTS.md, when a candidate receives an owner, then the Issue records the typed artifact target and required outcome, but no skill/AGENTS.md file is modified automatically.
- AC-007:（原典 AS-7 — Duplicate failures remain connected）Given the same root cause appears repeatedly in any worktree/session, when capture runs with a matching Improvement Fingerprint, then gwt merges distinct occurrence metadata, links local-only evidence, resolves live GitHub owners, and converges remote duplicates to one canonical owner.
- AC-008:（原典 SC-001）`cargo test -p gwt-core -p gwt --all-features` が成功する。
- AC-009:（原典 SC-002）`cargo test -p gwt-github --all-features` が成功する。
- AC-010:（原典 SC-003）`cargo clippy --all-targets --all-features -- -D warnings` が成功する。
- AC-011:（原典 SC-004）`cargo fmt --check` が成功する。
- AC-012:（原典 SC-005）同じ repository の異なる worktree から同じ fingerprint かつ異なる trusted producer event を capture すると candidate は 1 件になり distinct occurrence は 2 件になる。同じ event replay は candidate/occurrence とも増えない。（Retirement で失効）
- AC-013:（原典 SC-006）fresh search で exact open Issue/SPEC owner が 1 件見つかる場合、public Issue create は 0 回、owner link と idempotent occurrence update は 1 回になる。（Retirement で失効）
- AC-014:（原典 SC-007）fully paginated authoritative search が exact active/historical owner 0 件を証明し、current contract registry が `IMPLEMENTATION-GAP` を返す場合だけ typed-template plain Issue が 1 件作成され、marker/readback/local link が一致する。（Retirement で失効）
- AC-015:（原典 SC-008）auth、authoritative corpus refresh、empty corpus、rate limit、parse、network、privacy validation、owner ambiguity、routing の各 pre-mutation failure で public create/comment/update は 0 回になり、candidate に `blocked` と具体的な reason が残る。（Retirement で失効）
- AC-016:（原典 SC-009）request 送信後の response/readback failure は `remote-outcome-unknown` になり、次回は marker の authoritative 再検索が完了するまで追加 mutation を 0 回に保つ。（Retirement で失効）
- AC-017:（原典 SC-010）二台相当の独立 store と delayed search-index fixture で同時 Owner Resolution を実行しても、最小 Issue number を canonical owner として選び、duplicate を明示的に reconcile し、reconciliation failure では追加 create を停止する。（Retirement で失効）
- AC-018:（原典 SC-011）legacy worktree-local stores の candidate が synthetic legacy fingerprint、aggregate occurrence count、evidence provenance を失わず repo-scoped store に統合され、既存 19 件のような分断状態を再現する fixture で再 import が冪等になる。（Retirement で失効）
- AC-019:（原典 SC-012）live gwt backend/WebSocket と実 Improvement Inbox module を使う Playwright E2E が capture -> cross-worktree visibility -> existing owner link または new Issue create -> repo-local direct self-improvement Stop pass/fail-closed を実証する。mock WebSocket の component test や Rust-only fake transport testだけでは E2E 完了としない。（Retirement で失効）
- AC-020:（原典 SC-013）`memory.add` 単独では candidate capture、owner link/create、promotion complete のいずれにも遷移しない。（Retirement で失効）
- AC-021:（原典 SC-014）target project A/B が同じ producer event id で同じ owner に link しても random Source Scope Nonce により opaque occurrence は 2 件になり、A 内 replay は増えない。revisioned #3165-compatible reader fixture が private repo slug/path/nonce を含まない Owner Projection を owner 単位で取得できる。実 queue join は refreshed SPEC #3165 T-168〜T-170 が検証する。（Retirement で失効）
- AC-022:（原典 SC-015）remote transport が応答しない場合でも direct Stop の Owner Resolution は Resolution Budget 内で終了し、`blocked(reason:timeout)` と再試行手順を返す。（Retirement で失効）

### 2026-07-07 Addendum（原典 AS-8〜AS-10）

- AC-023:（原典 AS-8 — Workflow gate failure captures candidate）Given gwt repo の hook/policy が高確度の workflow contract violation を検出した, When the first allowlisted deterministic event is emitted, Then gwt stores or updates an Improvement Candidate with `source:agent-failure`, `target_artifact:issue-spec-workflow`, `classification:gwt-caused`, `confidence:high`, and a typed Improvement Fingerprint. Repeated Stop is not required for capture.
- AC-024:（原典 AS-9 — Capture precedes automatic owner resolution）Given the candidate was auto-captured, When it satisfies Promotion Eligibility, Then Owner Resolution runs before the gwt self-improvement Stop hook decides whether completion is safe. The Stop hook handles only fail-closed exceptions.
- AC-025:（原典 AS-10 — Eligible workflow failures promote unattended）Given a workflow failure candidate has sufficient Typed Failure Evidence and a supported gwt-caused classification, When capture completes, Then gwt resolves, links, updates, or creates its `akiojin/gwt` Durable Owner without human approval. Ineligible or ambiguous candidates remain `needs-evidence` or `blocked`.

### 2026-07-13 Addendum（原典 AS-14〜AS-26）

- AC-026:（原典 AS-14 — Deterministic violation qualifies once）Given a gwt-owned gate emits allowlisted `contract_id`, `failure_code`, source event id, target artifact, routing basis revision, and sanitized evidence digest, When the first distinct occurrence is captured, Then it becomes eligible for unattended Owner Resolution.
- AC-027:（原典 AS-15 — Interpretive evidence requires corroboration）Given a high-confidence classification comes from an explicit structured agent capture rather than a deterministic gate, When fewer than two distinct sessions report the same Improvement Fingerprint, Then it remains `needs-evidence`. When a second distinct session reports it, Then it becomes eligible. Replaying the same event or Stop loop does not satisfy this threshold.
- AC-028:（原典 AS-16 — Cross-worktree store is canonical）Given two worktrees of the same repository capture the same fingerprint, When either lists candidates, Then both observe one repo-scoped candidate with merged distinct occurrences and local-only evidence references.
- AC-029:（原典 AS-17 — Exact active owner wins）Given an Authoritative Owner Corpus contains one exact open Issue or active SPEC by fingerprint marker or revision-pinned contract mapping, When Owner Resolution runs, Then gwt ensures at least one immutable sanitized occurrence marker exists, paginates readback comments, and records exactly one logical occurrence in Owner Projection. A cross-machine race may leave duplicate physical comments with the same marker; they are audit-visible, logically deduped, and never trigger another comment on retry. A SPEC's normative sections are not auto-edited.
- AC-030:（原典 AS-18 — Proven zero creates one plain Issue）Given the Authoritative Owner Corpus completed all pages with no active or historical exact owner and the revision-pinned registry proves `IMPLEMENTATION-GAP`, When Owner Resolution runs, Then one sanitized plain `akiojin/gwt` Issue is created with a machine-readable fingerprint marker, read back, and linked. Semantic search alone cannot prove zero or routing.
- AC-031:（原典 AS-19 — Pre-mutation uncertainty fails closed）Given authoritative refresh, auth, network, rate limit, parsing, privacy, routing, or owner selection fails before request submission, When Owner Resolution runs, Then public mutation count is zero and the candidate becomes `blocked` with a typed reason, retry metadata, and remediation.
- AC-032:（原典 AS-20 — Post-mutation uncertainty is adopted safely）Given a create/update request may have reached GitHub but response or readback fails, When the attempt ends, Then the candidate becomes `remote-outcome-unknown`, no additional mutation is attempted, and retry first refreshes the Authoritative Owner Corpus and adopts the exact marker if present.
- AC-033:（原典 AS-21 — Cross-machine duplicates converge）Given two machines both pass the pre-create search before GitHub indexes either Issue, When both Issues become visible, Then the lowest Issue number is canonical, every other exact-fingerprint Issue is commented and closed as a duplicate when permissions allow, and reconciliation failure blocks further create.
- AC-034:（原典 AS-22 — Legacy candidates survive migration honestly）Given legacy records contain only `dedupe_key` and aggregate `occurrences`, When imported, Then gwt creates a deterministic synthetic legacy fingerprint, preserves the scalar as `legacy_occurrence_count`, records one provenance entry rather than inventing event ids, copies available evidence by digest, and keeps the candidate `needs-evidence` until new typed evidence arrives.
- AC-035:（原典 AS-23 — Closed owner recurrence is explicit）Given an exact closed owner has exactly one non-conflicting resolution marker comment whose actor is a non-bot GitHub account with `author_association` `OWNER`, `MEMBER`, or `COLLABORATOR`, and the marker contains merged PR/commit, verified-at, and first fixed release, When occurrence-scoped typed recurrence evidence from a registered recurrence-capable producer contains observed-at plus installed gwt version and/or build commit strictly after that verified resolution, Then the regression exception creates one Issue referencing the closed owner. An untrusted or bot actor, missing/unknown association, multiple/conflicting markers, or missing/incomparable/equal/pre-resolution/contradictory proof becomes `blocked(reason:ambiguity)` with zero reopen/update/create.
- AC-036:（原典 AS-24 — Manual owner selection is safe）Given multiple plausible active owners exist, When the operator selects one from a fresh revision-tagged resolver result, Then `improvement.link_issue` verifies that exact `akiojin/gwt` owner and fingerprint, records the override audit, reads it back, and only then stores a Durable Owner.
- AC-037:（原典 AS-25 — Cross-project owner projection is private-safe and repairable）Given target projects A and B link the same upstream owner and emit the same producer event id, When the Owner Projection commits readback-verified bindings and either source-store snapshot update crashes, Then a revisioned #3165-compatible reader fixture sees one owner with two opaque occurrences, each candidate list repairs success from the projection, and no target repo slug, filesystem path, Source Scope Nonce, or raw candidate content is exposed. Replaying the event inside A remains one occurrence.
- AC-038:（原典 AS-26 — Stop resolution is bounded）Given GitHub or corpus refresh stalls, When the direct gwt-repo Stop hook attempts Owner Resolution, Then connect timeout is at most 3 seconds, total resolution time is at most 15 seconds, and timeout becomes `blocked(reason:timeout)` with a retry action.

### 2026-07-29 Addendum: managed-hook.failure Producer Boundary（原典 SC-016〜SC-017・AS-27〜AS-29）

- AC-039:（原典 SC-016）Focused tests prove fingerprint deduplication, unknown-producer rejection, one deterministic occurrence, two distinct interpretive sessions, and same-session non-corroboration.
- AC-040:（原典 SC-017）The producer reaches the existing bounded Owner Resolution path and persists only through the registered capture/store service; no private store write or resolver copy exists.
- AC-041:（原典 AS-27 — Registered managed-hook evidence reuses the typed foundation）Given `managed-hook.failure` emits gate ID, failure code, target artifact, contract revision, verified session key, and stable event key, when the registered producer captures the event, then fingerprinting, replay deduplication, eligibility, and bounded Owner Resolution use the existing FR-025/FR-039 service without a private store write or duplicate resolver.
- AC-042:（原典 AS-28 — Eligibility preserves deterministic and interpretive thresholds）Given one registered deterministic event, when eligibility is evaluated, then it qualifies once. Given interpretive evidence, when fewer than two distinct verified sessions report the same fingerprint, then it remains `needs-evidence`; the same-session replay never counts again, and a second distinct session makes it eligible.
- AC-043:（原典 AS-29 — Producer trust is registry-bound）Given an unknown producer, stale contract revision, mismatched gate or artifact, or transcript keyword prose, when capture is attempted, then it cannot claim registered deterministic eligibility and no unattended Owner Resolution is authorized from that input.

### 2026-09-05 Addendum: Retirement（原典 AC-R1〜AC-R8、存続する正本）

- AC-044:（原典 AC-R1）`crates/gwt/src/cli/improvement*.rs`、`cli/hook/gwt_self_improvement_stop.rs`、`web/improvement-inbox-surface.js` が存在せず、`grep -rn "improvement" crates/gwt/src crates/gwt/web crates/gwt-skills/src` が無関係語を除き 0 件である
- AC-045:（原典 AC-R2）gwtd に `improvement.list` を送ると既存の unknown-subcommand 経路で拒否される（新しい拒否コードは作らない）
- AC-046:（原典 AC-R3）`.claude/settings.json`／`.codex/hooks.json` に `gwt-self-improvement-stop` が無く、`gwtd hook gwt-self-improvement-stop` が unknown として扱われる
- AC-047:（原典 AC-R4）`execution_control_stop_check` の integrity 違反ブロックと `execution_state` の settlement 拒否が、削除前と同じ理由文と repair guidance で発火する（候補 capture の note だけが消える。既存テストから "Self-improvement candidate" 断言を外して GREEN）
- AC-048:（原典 AC-R5）`provider_hooks` が生成する OpenCode／Hermes／OpenClaw の hook に `gwt-self-improvement-stop` が含まれないことを、akiojin/gwt origin の fixture でも検証する
- AC-049:（原典 AC-R6）`index.html` に `data-preset="improvement"` が無く、`socket-receive-dispatcher.js` の許可イベントに `improvement_*` が無く、Playwright headed（dark／light）でプリセット一覧に Improvement が出ず console／page error が無い
- AC-050:（原典 AC-R7）AGENTS.md と `coordination_guidance.rs` に Board → PM → `gwt-register-issue` の起票経路が明文化され、generated `gwt-coordination` SKILL.md に反映される（置き換え、2026-12-25 に明記：gwt の摩擦と不具合は、掲示板から PM を通さず、担当と PM のどちらからも同じ経路で直接報告する。後継は specs/core/gwt-feedback-reporting-path.md（AC-5「PM 専用にしない」）。削除せず明記して残す）
- AC-051:（原典 AC-R8）`cargo test -p gwt-core -p gwt --all-features`、`cargo test -p gwt-skills`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo doc --workspace -D warnings`、`cargo fmt --check`、frontend unit テストが GREEN で、カバレッジ 90% 以上を維持する

## 非機能要件

なし（原典に独立した非機能要件の節はない。v1 の NF-001〜NF-003 は原典に対応する記述がないため削除し、欠番とする。時間上限は機能要件 FR-035 と用語 Resolution Budget が定める）。

## 依存仕様

なし（front matter の depends_on は空）。以下は原典が挙げる関連で、形式的な依存ではない。

原典の Related Artifacts:

- Existing SPEC: #1935 managed skills / hooks / startup self-heal
- Existing SPEC: #2805 memory / lessons semantic search and `memory.add`
- Existing SPEC: #2784 safe SPEC registration workflow
- Existing SPEC: #1938 GitHub Issue/PR UI surfaces
- Existing SPEC: #2018 Board coordination timeline
- Existing SPEC: #1942 gwtd JSON operation contract
- Implementation-gap Issue: #3284 oversized SPEC writer bootstrap for #3248 P7C
- Discussion: 2026-06-23 gwt self-improvement feedback loop discussion with user-approved automation/privacy/routing boundaries

原典 2026-07-07 Addendum 末尾の owner 記述（先頭の項目は原典の欠落範囲にかかり、途中から残っている）:

- （原典欠落）…t Knowledge Injection and Lane-Aware Deny Content」（FR-191〜FR-193 / AS-169〜AS-171 / T-313〜T-316）が owner。
- **反復 blocker の Monitor queue 可視化・優先提示**: SPEC 3165 の「2026-07-09 Addendum: Repeated-Blocker Visibility in Monitor Queue」（FR-053〜FR-055 / T-168〜T-170）が owner。現 addendum の manual-promotion 前提は別 phase で更新し、本 SPEC の sanitized Owner Projection（FR-041）だけをデータ源にする。
- 本 SPEC は capture / Inbox / occurrence metadata に加えて Durable Owner Resolution を所有する。上記 2 addendum は SPEC #3248 FR-131 の連携契約と、本 SPEC の FR-009/FR-019/FR-034/FR-041 のデータを消費する下流である。

原典 2026-07-13 Addendum「Owner と互換境界」:

- Existing Approve/Create public Issue controls (T-912/T-915) are reinterpreted as an eligible blocked retry/audit surface. They are hidden for ineligible/needs-evidence candidates and are no longer the default gate for eligible candidates.
- SPEC #3164 owns the source-repo candidate repository, evidence/fingerprint, Owner Resolution, public mutation safety, owner projection, bounded direct Stop behavior, and compatibility migration.
- Issue #3284 owns the missing supported multipart writer and executable pre-P7A bootstrap repair for SPEC #3248 P7C. SPEC #3248 P7A owns workflow-gate detection and typed failure emission only after #3284 completes, corrected P7C artifacts are safely writable, and those artifacts are refreshed/read back; until then P7A launch is blocked.
- SPEC #3165 T-168〜T-170 remains the downstream queue/priority owner, but its current manual-promotion premise must be refreshed in a separate phase before it consumes FR-041. No new Self Improve SPEC or duplicate Issue is required.

原典 2026-09-05 Addendum「関連」:

- Issue #3248: LaneProfile `policy_flags` から `self_improvement_stop` / `self_improvement_capture` を除去（FR-018、AS-13 / AS-14 失効）。
- Issue #3950: 対象テストが削除に含まれるため本作業のマージで解消。
- Issue #3393: `managed-hook.failure` producer の consumer が無くなる。

## 設計

Retirement の削除対象（原典 2026-09-05 Addendum。原典は「正本は tasks の T-R01〜T-R10」と記す）:

- Rust: `cli/improvement*.rs` 4 ファイル、`cli/hook/gwt_self_improvement_stop.rs`、`hook/mod.rs` / `bin/gwtd.rs` / `cli.rs` / `cli/json_envelope.rs` の dispatch、`cli/env/{mod,default,tests}.rs` の `OwnerClient` 関連、`app_runtime/{mod,frontend_action_log,project_tabs,migration,tests}.rs` の improvement handler・state・event、`execution_state.rs` / `hook/execution_control_stop_check.rs` の `execution_integrity_capture_note` 呼び出し（**integrity 違反のブロックと repair guidance は残す**）。
- gwt-skills: `provider_hooks.rs` の `self_improvement_stop` 分岐と `is_gwt_repository`、`settings_local.rs` の関連テスト。
- Web: `improvement-inbox-surface.js`、`index.html` の improvement プリセット、`app.js` / `socket-receive-dispatcher.js` の improvement state・event、`styles/app.css` の improvement ルール、関連 `__tests__`。
- 委託 hook: `.claude/settings.json` / `.codex/hooks.json` の `gwt-self-improvement-stop` エントリ。
- テスト: `tests/improvement_cli_test.rs`、`tests/gwtd_cli_test.rs` / `tests/hook_workflow_policy_test.rs` の self-improvement 系。

触らないもの: `gwt-github` の `OwnerRepositoryClient` / `OwnerMutationError`（Issue Monitor の auto-claim が共用）、Issue Monitor / autonomous mode、`memory.add`。

原典の plan／data-model／contract の各成果物（Issue #3164 の別コメント）は、削除済み subsystem の設計であり転記していない。

## 変更履歴

- 2026-12-04: Issue #3164 から転記（version 1, revision 1）。Retirement Addendum により retired として登録
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3164 のコメント 4898984616）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-017・FR-026〜FR-042、AC-002〜AC-043、AC-047〜AC-048 の欠落句、目的・対象外・用語・振る舞い・依存仕様。原典に無い NF-001〜NF-003 は削除）。FR-018・FR-025・AC-001・AC-044〜AC-046・AC-049〜AC-051 は v1 のまま。
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行（AC-001〜AC-051）と ID なしの規範的な箇条を、原典（Issue #3164 の spec コメント 4898984616、2026-09-05 更新）と箇条単位で照合した。要約になっていた 2 行（AC-001＝原典 AS-1、FR-025）を原典の全文（英語）に差し替え、FR-018 を、和訳に原典の欠落部分の推測（「手動報告と同じ」）が入っていたため、原典に残る原文（切り詰めの印まで）に差し替えた（差し替え 3 件、追加 0 件）。ほかの行は変更なし。
- v4 r1（2026-12-25、#8149）：存続する正本として残していた AC-050 に、gwt-feedback-reporting-path による置き換えを明記した。文面は変えていない。
