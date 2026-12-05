---
id: spec-registration-skill
title: gwt-register-spec スキル — SPEC 登録の検証・ライフサイクル・hard fail 契約
area: skills
version: 1
revision: 1
status: current
depends_on:
  - skill-system-and-hooks
issues:
  - 2784
supersedes_issues:
  - 2784
---

# gwt-register-spec スキル — SPEC 登録の検証・ライフサイクル・hard fail 契約

> 転記注記：出典は Issue #2784 の本文に格納された SPEC 本体（`artifact:spec`）。原典の受け入れシナリオ 1〜5 は AC-001〜AC-005 へ対応づけた。FR-001〜FR-014 は原典 ID を保持する。原典の tasks 節（Phase A〜E）は転記対象外。
>
> 差異注記（2026-07-28 コメント）：原典 FR-013 の hard fail 契約は、その後の `spec_validate` 配線に伴い扱いが変更された。`issue.spec.edit` 経路では検証失敗は warn-only（警告のみで編集は通る）に緩和され、「検証失敗時に Issue を作成しない」契約は skill の create 前段でのみ維持される。検証ルール本体（FR-003 / FR-005 のルール集合）自体は保全される。本ファイルは FR-013 を原典どおり転記し、この変更を差異として記録する。

## 目的と対象範囲

SPEC（仕様 Issue）の登録を、検証付きの決まった手順で行うための skill `gwt-register-spec` を定義する。skill 定義文書、本文テンプレート、検証ルール、recovery 手順を canonical に持ち、検証は pure 関数として実装して CLI ライフサイクル（`gwtd register ...`）と Stop-block hook で強制する。

## 対象外

- SPEC が不要な通常 Issue の登録（gwt-register-issue の範囲。FR-011）。
- 検証ルール自体の変更（ルール本体は保全対象。差異注記を参照）。

## 用語

- **canonical skill 定義**：`.claude/skills/gwt-register-spec/SKILL.md`。`.codex/skills/` 側は配布機構で自動同期される（FR-009）。
- **lifecycle 状態**：`.gwt/skill-state/register-spec.json` に記録される登録セッションの状態（active / aborted / completed）。
- **hard fail**：検証失敗時に後続処理（Issue 作成）を行わず abort する契約（FR-013）。

## 振る舞い

### Primary User Story

SPEC を新規登録する作業者は、gwt-register-spec を経由することで、7 つの必須セクションと検証ルールを満たした本文だけが Issue として作成されることを保証される。検証に失敗した場合は Issue は作成されず、ValidationIssue 一覧と修正ポイントが返される。

### シナリオ

1. 正常系：検証を通過した本文で `gwtd register` ライフサイクルが完了し、SPEC Issue が作成される。
2. 検証失敗：ValidationIssue 一覧が返され、Issue は作成されず lifecycle は abort される。
3. Stop-block：`register-spec.json` が active の間、Stop hook がセッション終了を block する。
4. 半完成状態の recovery：create 成功 / edit 失敗の場合は Issue 番号が報告され、手動再投入手順（`gwtd issue spec <n> --edit spec -f <body>`）で復旧する。
5. roundtrip 検証失敗：`--section spec` が空または必須 section 欠損の場合、recovery 手順を示して abort する（silent success させない）。

## 機能要件

- **FR-001**: `.claude/skills/gwt-register-spec/SKILL.md` を新規作成し、`name: gwt-register-spec` frontmatter と「When to use / Ownership / Inputs / Workflow / Validation rules / Failure policy / Recovery / Exit CLI」セクションを持つ canonical skill 定義とする
- **FR-002**: `.claude/skills/gwt-register-spec/references/body-template.md` を新規作成し、7 required sections (背景 / ユビキタス言語 / ユーザーシナリオと受け入れシナリオ / 機能要件 / 成功基準 / Out of Scope / Related Artifacts) の skeleton と各 section の記入指針を提示する
- **FR-003**: `.claude/skills/gwt-register-spec/references/validation-rules.md` を新規作成し、title regex / H1 一致 / 7 sections 存在 / FR-NNN 行 1 件以上 / `[NEEDS CLARIFICATION]` 不在 / roundtrip 後の `--section spec` 非空、の検証ルールを document する
- **FR-004**: `.claude/skills/gwt-register-spec/references/recovery.md` を新規作成し、create 成功 / edit 失敗の半完成状態に対する Issue 番号報告と `gwtd issue spec <n> --edit spec -f <body>` 手動再投入手順を document する
- **FR-005**: skill body validation の pure 関数を `crates/gwt-github/src/spec_validate.rs` (または `crates/gwt-skills/src/spec_format.rs`) として新規実装し、`validate_spec_body(body: &str, title: &str) -> Vec<ValidationIssue>` シグネチャを公開する。ValidationIssue は { severity: Structural|Format, location, message } を持つ
- **FR-006**: `gwtd register start --spec-title <t>`、`gwtd register phase --spec <n> --label <label>`、`gwtd register complete --spec <n>`、`gwtd register abort --spec <n|null> --reason '<text>'` の 4 subcommand を実装する。既存 `gwtd discuss/plan/build` の lifecycle CLI pattern (SPEC-1935 FR-014p/q/r) と同じパターンに従う
- **FR-007**: `crates/gwt-core/src/skill_state.rs` を拡張し、`.gwt/skill-state/register-spec.json` に lifecycle 状態 (active / aborted / completed) と current spec id (作成された場合) を記録する
- **FR-008**: Stop-block hook (`skill-register-spec-stop-check`) を追加し、`register-spec.json` が active のとき `{"decision":"block","reason":"..."}` を返して Stop を block する。`stop_hook_active` フラグを尊重して fail-safe にする
- **FR-009**: `.codex/skills/gwt-register-spec/SKILL.md` は `crates/gwt-skills/src/distribution.rs` の include_dir 経由で `.claude/skills/` から自動同期される。手書きしない
- **FR-010**: `.claude/skills/gwt-discussion/SKILL.md` の Action Bundle 例に "Register Spec" を追加し、Phase 4 "If new or updated behavior needs a SPEC" の reference リストに gwt-register-spec を追加する。`references/registration.md` は gwt-register-spec に委譲する旨を明示
- **FR-011**: `.claude/skills/gwt-register-issue/SKILL.md` を更新し、"SPEC が必要なときは gwt-discussion → gwt-register-spec の順" と明示する。SPEC 作成は依然として gwt-register-issue の責務外
- **FR-012**: `AGENTS.md` の「開発ワークフロー > 実装前ワークフロー > 仕様策定 Step 3」に「SPEC 作成は gwt-register-spec を経由する」を追記する
- **FR-013**: validation 失敗時、skill は GitHub Issue 作成を一切行わず、ValidationIssue 一覧 + 修正ポイントを caller に返して abort する (FR-005 と連動する hard fail policy)。※ 2026-07-28 の変更で `issue.spec.edit` 経路は warn-only に緩和された（転記注記の差異注記を参照）。create 前段の hard fail は維持される
- **FR-014**: roundtrip 検証で `--section spec` が空または期待 section が欠損していた場合、skill は recovery 手順を示して `gwtd register abort` で lifecycle を終了する。silent success させない

## 受け入れ基準

- **AC-001**: シナリオ 1（正常系）のとおり、検証通過した本文でのみ SPEC Issue が作成され lifecycle が完了する。
- **AC-002**: シナリオ 2（検証失敗）のとおり、Issue は作成されず ValidationIssue 一覧が返って abort される。
- **AC-003**: シナリオ 3（Stop-block）のとおり、lifecycle active 中は Stop が block される。
- **AC-004**: シナリオ 4（半完成状態の recovery）のとおり、Issue 番号報告と手動再投入で復旧できる。
- **AC-005**: シナリオ 5（roundtrip 検証失敗）のとおり、recovery 手順提示つきで abort され silent success しない。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- スキルシステムとフック（`skill-system-and-hooks`、#1935）：lifecycle CLI pattern（FR-014p/q/r）と skill 配布機構の owner。FR-006 / FR-009 はその上に構築される。

## 設計

原典の実装境界（2026-07-28 コメントの要約）：

- `spec_validate` ライブラリは当初 orphan（未配線）であり、配線に際して FR-013 の扱いを経路別に分けた（create 前段＝hard fail 維持、edit 経路＝warn-only）。
- 検証ルール本体は保全対象であり、配線変更でルールを弱めない。
- SPEC #3060（未転記）との整合が実装時の境界として原典に記録されている。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2784 から転記。2026-07-28 コメントによる FR-013 の経路別扱い（edit は warn-only、create 前段は hard fail 維持）を差異注記として記録した。
