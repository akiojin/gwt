---
id: coordination-domain
title: Coordination ドメイン — Shared Board・Agent Card・repo-local Provider
area: core
version: 4
revision: 2
status: current
depends_on: []
issues:
  - 1974
supersedes_issues:
  - 1974
---

# Coordination ドメイン — Shared Board・Agent Card・repo-local Provider

> 転記注記：出典は Issue #1974 の本文に格納された SPEC 本体（`artifact:spec`）。本文の spec 節は過去に上書きされており、原典の現行形は「2026-08-07 Current Baseline（normative reconstruction）」を正本とし、これに 2026-08-05 Amendment（Phase 14 reconciliation）、2026-09-18 Amendment（#4444 bounded board.show）、Issue #4252 amendment（Store handle lifecycle）、2026-10-21 FR-066 受入面の明確化、2026-11-09 Amendment（#6906 lifecycle and PM context isolation）が積み重なった形である。Phase 15 までの原交付分（旧 FR-001〜FR-062 相当）は本文の上書きで現行 artifact には残っていないため、転記対象は現行 artifact が定義する契約に限る。原典の成功基準 SC-035〜SC-038 は AC-001〜AC-004 へ、AC-4444-1 は AC-005 へ、AC-4252-1 は AC-006 へ、AC-6906-1 は AC-007 へ対応づけた。FR-063〜FR-069、FR-4444-1〜FR-4444-4、FR-4252-1〜FR-4252-3、FR-6906-1〜FR-6906-3 は原典 ID を保持する。原典に非機能要件の独立節はないため、非機能要件は「なし」と明記する（性能・検証条件は各基準に含まれる）。
>
> 状態注記：原典の baseline は「Original Coordination / Shared Board delivery through Phase 15 is complete. The later recovery milestone is not complete on current develop」と記録するが、その後の記録では、2026-09-21 に PM が「実装残が無いことを origin/develop のコードで確認」して Issue を close し、2026-10-20〜21 に T-186〜T-188 の横断受入が PR #5846 で配送確定した（T461 横断受入）。Phase 14 の完了条件は FR-063〜FR-069 と AC-001〜AC-004（原典 SC-035〜SC-038）に current-branch の実装と検証証拠があることであり、未マージ branch の歴史的証跡は完了証拠にならない。

## 目的と対象範囲

Coordination ドメイン（Shared Board、Agent Card、repo-local Provider）の契約を定める。（読み替え、2026-12-25：掲示板の正本は GitHub Discussions であり、repo-local の保存は控えと、届くまでの投稿の置き場である）本仕様は Coordination contract、cross-owner readback、acceptance reconciliation の owner である。特に現行形では、Board / recovery record が worktree origin と recovery identity を保持すること、Board append の deterministic identity による冪等性、Recovery Store との連携、Recovery Center の public-safe projection を扱う。

## 対象外

- Recovery Store / Board outbox の第2実装を本仕様に作ること（実装 owner は #1921）。
- Intake / Execution の behavioral lane や `SessionKind` を復活させること。
- Slack / Teams 固有 delivery implementation（#2963）。（2026-12-25 補足：Slack・Teams は掲示板の元から外れた（オーナー裁定 2026-12-10）。掲示板の正本は GitHub Discussions で、持ち主は specs/core/board-remote-discussion-sync.md）
- Board 本体への独立 facet 追加（PM裁定 2026-10-21、Board 8a042d22 で範囲外と確定。受入面は Recovery Center 側の2 facet）。
- GUI、provider/storage projection（#4406）、archive pagination、board.show 以外の operation の validation（#4444 amendment の範囲外事項）。
- Store-format migration、Recovery Center layout redesign（#4252 amendment の範囲外事項。原典：No Store-format migration or Recovery Center layout redesign is included）。
- Historical Board posts、Board UI、manual Board posting、Stop lifecycle behavior（#6906 amendment の範囲外事項）。

## 用語

- **worktree origin**：behavioral lane ではなく、branch-backed / branchless ephemeral 等の起動元形態。
- **Recovery intent**：Board append 前に durable に記録され、deterministic identity と exact payload を持つ pending effect。
- **Recovery Store**：pending / acknowledged / conflicted を current Session / project identity に束縛して保持する durable store。実装 owner は #1921。
- **deterministic Board identity**：retry 時も同じ logical append を指し、payload 不一致の identity reuse を拒否する caller-supplied id。

## 振る舞い

1. branchless ephemeral worktree 起点の session でも、Board entry は action lane を再導入せず worktree origin と recovery identity を保持する。
2. append 前後の crash / disconnect / response loss でも、再試行は同じ deterministic identity を使い、Board へ 0 または 1 回だけ materialize される。
3. matching acknowledgement だけが pending intent を terminalize し、foreign Session / project / payload / provider acknowledgement は受理しない。
4. Recovery Center / Board projection は pending・conflicted・acknowledged を表示し、worktree origin で filter / deep-link できるが Intake / Execution action lane を復活させない。
5. provider が caller-supplied identity と exact acknowledgement を保持できない場合、local fallback で成功を偽装せず fail closed にする。

### board.show の bounded 読み取り（2026-09-18 Amendment、Issue #4444）

Agents need to read recent coordination without consuming the whole context window. Given more than 20 visible snapshot entries, board.show with no limit returns the latest 20 in existing chronological order. Given limit:15 (including with all:true), it returns at most the latest 15 visible entries.

### Store handle lifecycle（Issue #4252 amendment）

- Reloading Recovery Center in one client/project invalidates only that client's previous handles. Another client's handles keep working. A handle replayed from a different client or project is refused.
- A closed or replaced project tab cannot authorize an old action. A stale generation or unknown handle returns an explicit error containing the supplied opaque action handle and the reason, without exposing private recovery/session identity or paths.
- After a worktree is deleted, saved Session repository identity addresses the same authority Store. A saved identity mismatch or malformed identity fails closed; no fallback silently selects a different Store.
- Missing authority storage is distinguishable as not_found. Reading never creates an authority directory, changes permissions, creates lock files, or repairs revision heads. Missing storage differs from unreadable/corrupt storage. The existing writer/recovery repair APIs retain their repair contract.

### lifecycle と PM context isolation（2026-11-09 Amendment、Issue #6906）

A running implementation Session can receive repeated SessionStart events after provider compaction. Its started status is emitted once per gwt Session, and its Board body and hook output never inherit another Session's PM context. The registered PM retains its own PM reminder, standing instructions, freshness and peer messages.

## 機能要件

- **FR-063**: Board / recovery record は worktree origin と optional recovery identity を additive metadata として保持する。`origin_session_kind=intake` は使用しない。
- **FR-064**: Board append は caller-supplied deterministic identity に対して exact-payload idempotent であり、同一 id / 異なる payload は conflict として拒否する。
- **FR-065**: remote append 前に Recovery Store へ pending intent を durable に記録し、crash 後も同じ identity で再開できる。
- **FR-066**: Recovery Center の public-safe projection は worktree origin と recovery state を表示し、独立した2つの filter facet を提供する。Acknowledged record から対応する実 Board 記事の表示・focusへ deep-link し、Pending / Conflicted の架空記事を作らない。behavioral lane を分類軸にしない。Board 本体の独立 facet 追加は今回の受け入れ範囲外とする（PM裁定 2026-10-21、Board 8a042d22）。（廃止済み：設計正本 #7007 項目 151,259(1) の決定「Recovery Center は廃止する／いずれも作らない」により、この行のうち「Recovery Center」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-067**: acknowledgement / reconciliation は exact intent identity、Session、project、payload/provider receipt を照合し、matching intent だけを terminalize する。
- **FR-068**: persisted intent と projection は privacy allowlist / secret sanitization、current Session/project authority、rollback-safe atomicity を満たす。
- **FR-069**: provider が deterministic identity / acknowledgement を保存できない場合は zero false-ack / zero local-success fallback で fail closed にする。
- **FR-4444-1**: Preserve workspace/current-session audience filtering. Apply the explicit nonnegative integer limit after filtering; limit:0 returns no entries. Without limit use 20 unless all:true, which preserves the all-audience scope and removes the CLI default cap. Provider retention/history limits are unchanged.
- **FR-4444-2**: Reject unknown board.show params before reading the Board; list accepted workspace, all, limit keys using existing envelope validation.
- **FR-4444-3**: Preserve the board JSON field and add page metadata with total_entries (visible provider snapshot before CLI limit), returned_entries, and truncated. Do not claim total historical archive size.
- **FR-4444-4**: README and gwtd help document default/explicit/all behavior and payload cost: roughly N times serialized entry size plus metadata, no fixed byte cap; e.g. 20 entries at 2 KiB each is about 40 KiB, and all:true can exceed hundreds of KiB.
- **FR-4252-1**: Bind process-local action handles to client, project incarnation, and load generation; preserve independent clients/projects and refuse stale actions with a reason.
- **FR-4252-2**: Open existing recovery authorities using a validated saved ProjectKey and Session authority. Legacy Sessions without a saved repository key may resolve their available repository path; an available saved key is authoritative and is never replaced by a path fallback.
- **FR-4252-3**: Recovery Center uses a non-materializing Store opener and read-only listing. Validate authority, revision chains and existing heads under the existing record lock without writing; unavailable locking/storage fails closed.（廃止済み：設計正本 #7007 項目 151,259(1) の決定「Recovery Center は廃止する／いずれも作らない」により、この行のうち「Recovery Center」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-6906-1**: Deduplicate lifecycle started status by gwt Session identity, including repeated SessionStart and initial prompt fallback, without suppressing a different Session.
- **FR-6906-2**: Generate lifecycle Board bodies only from Session/Issue metadata, independently of hook additionalContext.
- **FR-6906-3**: PM-only hook context requires the exact registered PM Session as well as its canonical PM worktree. A foreign Session or hook cwd cannot confer PM authority.

## 受け入れ基準

- **AC-001**: origin metadata と deterministic identity の serialization / compatibility / collision tests が current `develop` で PASS（原典 SC-035）。
- **AC-002**: Recovery Store / Recovery Center の pending→acknowledged、crash retry、filter/deep-link が current worktree-form 語彙で動作する（原典 SC-036）。（廃止済み：設計正本 #7007 項目 151,259(1) の決定「Recovery Center は廃止する／いずれも作らない」により、この行のうち「Recovery Center」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-003**: duplicate append、foreign acknowledgement、payload mismatch、crash points、privacy fault の adversarial tests が PASS（原典 SC-037）。
- **AC-004**: SPEC #1921 / #3384 / #1974 の canonical readback、full affected verification、browser/user verification が current merged commit で揃う（原典 SC-038）。
- **AC-005**: Explicit limit, default cap, unknown-key refusal, readable payload estimate, and regression verification satisfy Issue #4444 AC-1 through AC-6（原典 AC-4444-1。原典ではチェック欄付きで記録されていたが、チェック欄は持ち越さない）。
- **AC-006**: Issue #4252 AC-1 through AC-5 pass on the delivered source, including independent-client replay/refresh, closed-tab refusal, deleted-worktree discovery, and no-write not_found regressions（原典 AC-4252-1。同上）。（一部置き換え、2026-12-27 に明記：Recovery Center の画面は作らないので、その画面の読み直しと、閉じたタブからの操作を断る部分は当てはまらない（消えた作業フォルダーの記録を見つけること、読むだけで何も書かないことは有効）。FR-066・FR-4252-3 の廃止）
- **AC-007**: Issue #6906 AC-1 through AC-3 have regression evidence and are delivered to develop（原典 AC-6906-1。同上）。
- **AC-008**: Regression tests for limit:15, unknown key refusal, and default cap pass; cargo test -p gwt --all-features and cargo clippy --all-targets --all-features -- -D warnings pass（原典 2026-09-18 Amendment「Success criteria」。元は ID なし、転記時に付番）。
- **AC-009**: Run the targeted recovery_store/runtime/controller regressions plus the approved CI-backed pre-pr verification matrix. UI behavior is verified with isolated checkout headed Chromium in dark/light themes and zero console/page errors. Required CI supplies broader Rust/clippy/coverage gates before delivery（原典 Issue #4252 amendment「Success criteria and related artifacts」。元は ID なし、転記時に付番）。

## 非機能要件

なし（原典に非機能要件の独立節はない。性能・検証条件は各機能要件と受け入れ基準に含まれる）。

## 依存仕様

- エージェント管理（#1921）：Recovery Store / durable Board outbox / acknowledgement / Recovery Center の implementation owner。
- Issue #3384：worktree-form vocabulary / backward-compatible presentation prerequisite。
- Workspace / Start Work（#2359）：Work / Session projection owner（本 recovery store の実装 owner ではない）。
- Board remote provider（#2963）：Slack / Teams 固有 delivery implementation の owner。（廃止済み：オーナー裁定 2026-12-10 で不採用。GitHub Discussions との同期の持ち主は `board-remote-discussion-sync`。削除せず明記して残す）
- スキルシステムとフック（skill-system-and-hooks）：hook integration の参照先（#6906 amendment）。
- PM エージェント（#3431）：PM authority の参照先（#6906 amendment）。

## 設計

- 配送順序（2026-08-05 Amendment）：(1) Issue #3384 が worktree-form vocabulary と backward-compatible presentation axis を持つ。(2) #1921 が current-develop Recovery Store、durable Board outbox、acknowledgement/reconciliation、privacy filtering、Recovery Center integration を持つ。(3) 本仕様は Coordination-domain contract owner として、両依存が配送され証拠が current develop から読めるようになった後にのみ T-184–T-189 を照合する。historical branch `8790fa2c6e7d3995a9ff209db61dde791ba61b7e`（`origin/work/20260613-0410` tip）は reference-only で、その Session / launch / lane 語彙は現行契約に先立つため wholesale に merge / cherry-pick してはならない。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1974 から転記。原典は本文格納型で、本文の上書きにより現行形は 2026-08-07 baseline reconstruction と後続 Amendment 群であることを転記注記に記録した。
- v2 r1（2026-12-08、#8149）：原典（Issue #1974 の本文の spec 節）と箇条単位で照合した。FR 17 件と AC-001〜AC-007 は原典と同文。原典にあって本ファイルに無かった 2026-09-18 Amendment（#4444）の Success criteria を AC-008、Issue #4252 amendment の Success criteria を AC-009 として原文のまま追加し、対象外に #4252 amendment の「Store-format migration、Recovery Center layout redesign を含まない」を追加した。差し替え 0 件、追加 2 件。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 3 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-066、FR-4252-3、AC-002。文面は変えていない。
- v4 r1（2026-12-25、#8149）：掲示板の正本を GitHub Discussions とする決定（2026-12-04、2026-12-10）に合わせ、目的・対象外・依存仕様に読み替えと廃止を明記した。要件の文面は変えていない。
- v4 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、置き換えの印を付けた（一部置き換え 1 件：AC-006）。文面は変えていない。
