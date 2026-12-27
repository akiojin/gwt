---
id: spec-registration-skill
title: gwt-register-spec スキル — SPEC 登録の検証・ライフサイクル・hard fail 契約
area: skills
version: 6
revision: 2
status: current
depends_on:
  - skill-system-and-hooks
  - spec-management
issues:
  - 2784
  - 8148
supersedes_issues:
  - 2784
---

# gwt-register-spec スキル — SPEC 登録の検証・ライフサイクル・hard fail 契約

> 転記注記：出典は Issue #2784 の本文に格納された SPEC 本体（`artifact:spec`）。原典の受け入れシナリオ 1〜5 は AC-001〜AC-005 へ対応づけた。FR-001〜FR-014 は原典 ID を保持する。原典の tasks 節（Phase A〜E）は転記対象外。
>
> 差異注記（2026-07-28 コメント）：原典 FR-013 の hard fail 契約は、その後の `spec_validate` 配線に伴い扱いが変更された。`issue.spec.edit` 経路では検証失敗は warn-only（警告のみで編集は通る）に緩和され、「検証失敗時に Issue を作成しない」契約は skill の create 前段でのみ維持される。検証ルール本体（FR-003 / FR-005 のルール集合）自体は保全される。本ファイルは FR-013 を原典どおり転記し、この変更を差異として記録する。
>
> 変更注記（v2、2026-12-07）：登録先に「仕様ファイル」を加えた（オーナー決定 2026-12-07：登録スキルは廃止せず、ファイル方式へ書き換える）。仕様をファイルで持つプロジェクトでは、登録は `specs/<領域>/<仕様ID>.md` の起草と PR の作成になる（FR-015〜FR-020、AC-006〜AC-008）。Issue 方式の契約（FR-001〜FR-014）は、仕様を Issue で持つプロジェクト向けに残す。現行の配置との差異：スキル名 `gwt-register-spec` は配布物から撤去済みで、登録手順は `gwt-register-issue` の設計が要る登録が持つ（`crates/gwt-skills/tests/managed_assets_contract_test.rs` が別名の不在を固定）。FR-001〜FR-004・FR-009〜FR-012 が指すファイル名はこの点で現行と食い違うが、原典の記録として文面を変えていない。CI の仕様検査（spec-validate）は本版の時点で未実装である。

## 目的と対象範囲

SPEC（仕様 Issue）の登録を、検証付きの決まった手順で行うための skill `gwt-register-spec` を定義する。skill 定義文書、本文テンプレート、検証ルール、recovery 手順を canonical に持ち、検証は pure 関数として実装して CLI ライフサイクル（`gwtd register ...`）と Stop-block hook で強制する。

## 対象外

- SPEC が不要な通常 Issue の登録（gwt-register-issue の範囲。FR-011）。
- 検証ルール自体の変更（ルール本体は保全対象。差異注記を参照）。
- 既存 SPEC (#1932, #2133, #2780 等) の bulk 再 validation または migration（既存 SPEC は legacy 形式として共存）（原典 Out of Scope (v1)）
- SPEC body の自動翻訳 / 言語切替（原典 Out of Scope (v1)）
- `.gwt/discussion.md` からの全自動 SPEC body 生成（agent が body を作る現契約を維持）（原典 Out of Scope (v1)）
- `gwt-fix-issue` の SPEC routing 統合（v2 候補）（原典 Out of Scope (v1)）
- web UI 経由の SPEC 作成（CLI 中心、UI は v2 候補）（原典 Out of Scope (v1)）
- SPEC body 内のリンク / 引用の自動 validation（FR / Acceptance numbering 以外の semantic check）（原典 Out of Scope (v1)）

## 用語

- **canonical skill 定義**：`.claude/skills/gwt-register-spec/SKILL.md`。`.codex/skills/` 側は配布機構で自動同期される（FR-009）。
- **lifecycle 状態**：`.gwt/skill-state/register-spec.json` に記録される登録セッションの状態（active / aborted / completed）。
- **hard fail**：検証失敗時に後続処理（Issue 作成）を行わず abort する契約（FR-013）。

## 振る舞い

### Primary User Story

SPEC を新規登録する作業者は、gwt-register-spec を経由することで、7 つの必須セクションと検証ルールを満たした本文だけが Issue として作成されることを保証される。検証に失敗した場合は Issue は作成されず、ValidationIssue 一覧と修正ポイントが返される。

### シナリオ

1. **正常系 (Happy path)**: agent が gwt-discussion の Action Bundle "Register Spec" を選択し、title と body file を渡す。skill は validation を全 PASS して `gwtd issue spec create` で器を作成、続けて `gwtd issue spec <n> --edit spec -f <body>` で content を投入、最後に `gwtd issue spec <n> --section spec` で非空確認まで完了する。返り値として作成された Issue 番号と URL を agent に返す。
2. **Structural validation 失敗**: title が `SPEC:` で始まらない / 7 sections のいずれかが欠損 / FR-* 行が 0 件 / `[NEEDS CLARIFICATION]` マーカーを含む場合、skill は GitHub Issue を一切作成せず、validation issue 一覧を agent に差し戻す。orphan Issue は作られない。
3. **Format-quality validation 失敗**: H1 が title と一致しない / FR ID が連続していない場合、skill は同様に Issue 作成を中止し format-quality issue を差し戻す。
4. **create 成功 / edit 失敗 (部分成功 = recovery 必要)**: `gwtd issue spec create` は成功したが `--edit spec` が GitHub API 失敗等で失敗した場合、skill は作成された Issue 番号と再投入手順を含む recovery 報告を返す。完全な ABORT 状態にせず agent が次に取るべき action を明示する。
5. **Lifecycle 連動**: skill 起動時 `gwtd register start --spec-title <t>`、各 milestone で `gwtd register phase --label <validation|create|edit|roundtrip>`、完了時 `gwtd register complete --spec <n>`、中断時 `gwtd register abort --spec <n|null> --reason <text>` を呼び、Stop-block hook がアクティブ中の Stop を block する。

## 機能要件

- **FR-001**: `.claude/skills/gwt-register-spec/SKILL.md` を新規作成し、`name: gwt-register-spec` frontmatter と「When to use / Ownership / Inputs / Workflow / Validation rules / Failure policy / Recovery / Exit CLI」セクションを持つ canonical skill 定義とする（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-002**: `.claude/skills/gwt-register-spec/references/body-template.md` を新規作成し、7 required sections (背景 / ユビキタス言語 / ユーザーシナリオと受け入れシナリオ / 機能要件 / 成功基準 / Out of Scope / Related Artifacts) の skeleton と各 section の記入指針を提示する（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-003**: `.claude/skills/gwt-register-spec/references/validation-rules.md` を新規作成し、title regex / H1 一致 / 7 sections 存在 / FR-NNN 行 1 件以上 / `[NEEDS CLARIFICATION]` 不在 / roundtrip 後の `--section spec` 非空、の検証ルールを document する（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-004**: `.claude/skills/gwt-register-spec/references/recovery.md` を新規作成し、create 成功 / edit 失敗の半完成状態に対する Issue 番号報告と `gwtd issue spec <n> --edit spec -f <body>` 手動再投入手順を document する（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-005**: skill body validation の pure 関数を `crates/gwt-github/src/spec_validate.rs` (または `crates/gwt-skills/src/spec_format.rs`) として新規実装し、`validate_spec_body(body: &str, title: &str) -> Vec<ValidationIssue>` シグネチャを公開する。ValidationIssue は { severity: Structural|Format, location, message } を持つ
- **FR-006**: `gwtd register start --spec-title <t>`、`gwtd register phase --spec <n> --label <label>`、`gwtd register complete --spec <n>`、`gwtd register abort --spec <n|null> --reason '<text>'` の 4 subcommand を実装する。既存 `gwtd discuss/plan/build` の lifecycle CLI pattern (SPEC-1935 FR-014p/q/r) と同じパターンに従う
- **FR-007**: `crates/gwt-core/src/skill_state.rs` を拡張し、`.gwt/skill-state/register-spec.json` に lifecycle 状態 (active / aborted / completed) と current spec id (作成された場合) を記録する
- **FR-008**: Stop-block hook (`skill-register-spec-stop-check`) を追加し、`register-spec.json` が active のとき `{"decision":"block","reason":"..."}` を返して Stop を block する。`stop_hook_active` フラグを尊重して fail-safe にする
- **FR-009**: `.codex/skills/gwt-register-spec/SKILL.md` は `crates/gwt-skills/src/distribution.rs` の include_dir 経由で `.claude/skills/` から自動同期される。手書きしない（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-010**: `.claude/skills/gwt-discussion/SKILL.md` の Action Bundle 例に "Register Spec" を追加し、Phase 4 "If new or updated behavior needs a SPEC" の reference リストに gwt-register-spec を追加する。`references/registration.md` は gwt-register-spec に委譲する旨を明示（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-011**: `.claude/skills/gwt-register-issue/SKILL.md` を更新し、"SPEC が必要なときは gwt-discussion → gwt-register-spec の順" と明示する。SPEC 作成は依然として gwt-register-issue の責務外（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-012**: `AGENTS.md` の「開発ワークフロー > 実装前ワークフロー > 仕様策定 Step 3」に「SPEC 作成は gwt-register-spec を経由する」を追記する（置き換え、2026-12-26 に明記：スキル `gwt-register-spec` は無い。仕様の登録は `gwt-register-issue` と `gwt-plan-spec` が受け持つ。登録の途中の状態と終わりの確認（FR-006〜FR-008）は有効。削除せず明記して残す）
- **FR-013**: validation 失敗時、skill は GitHub Issue 作成を一切行わず、ValidationIssue 一覧 + 修正ポイントを caller に返して abort する (FR-005 と連動する hard fail policy)。※ 2026-07-28 の変更で `issue.spec.edit` 経路は warn-only に緩和された（転記注記の差異注記を参照）。create 前段の hard fail は維持される（2026-12-27、#8149：確かめるのは gwtd の `issue.spec.create` で、スキルの案内ではない。題、大見出し、必須の見出し、`FR-` の行と番号、`[NEEDS CLARIFICATION]` を見て、足りない所を全部並べて断り、Issue を作らない。見出しは日本語でも英語でもよい。構造化した入力は、入力に欄がある背景、利用者の話、機能要件、成功基準だけを見る。）
- **FR-014**: roundtrip 検証で `--section spec` が空または期待 section が欠損していた場合、skill は recovery 手順を示して `gwtd register abort` で lifecycle を終了する。silent success させない
- **FR-015**: 登録先（SPEC の置き場）はリポジトリから決める。`specs/<領域>/<仕様ID>.md` の仕様ファイルを持つプロジェクトでは仕様ファイルへ、それ以外のプロジェクトでは `gwt-spec` Issue へ登録する。同じ設計を両方へ登録しない（v2 で追加）。
- **FR-016**: 仕様ファイルへの登録では、仕様 ID と領域を登録時に決め、フロントマターと固定見出しを持つ 1 ファイルを起草する。形式の正本はそのプロジェクトの仕様管理の仕様（gwt では spec-management）とする。新規の仕様は v1 r1 から始める（v2 で追加）。
- **FR-017**: 仕様ファイルへの登録では、PR を作る前に登録時チェックを行う。チェックは、パスとフロントマターの一致、仕様 ID の一意、フロントマターの必須項目、depends_on の参照先の実在、固定見出しの有無と順序、FR 行の存在と基準 ID の一意、受け入れ基準にチェック欄が無いこと、非機能要件の記載、変更履歴の記載、`[NEEDS CLARIFICATION]` の不在を対象にする。チェックに通らないファイルの PR を作らない（v2 で追加）。
- **FR-018**: 仕様ファイルの検証は、登録時チェックと CI の仕様検査の併用とする。CI の検査がマージの関門であり、登録時チェックはそれを置き換えない（v2 で追加）。
- **FR-019**: 仕様ファイルの登録は PR で届ける。その PR に実装の変更を混ぜない。必須の検査を通れば自動でマージしてよい。登録の確定は PR のマージ時点とする（v2 で追加。v4 で変更：v2 の「自動マージの対象にせず」は、オーナー裁定 2026-12-10 と 2026-12-13（裁定34）で「必須の検査を通れば自動マージでよい」に置き換えた。gwt 自身の開発の決まりであり、ほかのプロジェクトではそのプロジェクトの決まりに従う）。
- **FR-020**: 仕様ファイルへの登録の完了時、skill は仕様 ID、ファイルのパス、PR 番号、次の手順を返す（v2 で追加）。

## 受け入れ基準

- **AC-001**: **正常系 (Happy path)**: agent が gwt-discussion の Action Bundle "Register Spec" を選択し、title と body file を渡す。skill は validation を全 PASS して `gwtd issue spec create` で器を作成、続けて `gwtd issue spec <n> --edit spec -f <body>` で content を投入、最後に `gwtd issue spec <n> --section spec` で非空確認まで完了する。返り値として作成された Issue 番号と URL を agent に返す。（一部置き換え、2026-12-27 に明記：スキル `gwt-register-spec` は無く、「Register Spec」は `gwt-register-issue` の設計が要る登録が受け持ち、検証、作成、中身の書き込み、読み戻しの確認の順と、番号と URL を返すことは変わらない。FR-001・FR-010）
- **AC-002**: **Structural validation 失敗**: title が `SPEC:` で始まらない / 7 sections のいずれかが欠損 / FR-* 行が 0 件 / `[NEEDS CLARIFICATION]` マーカーを含む場合、skill は GitHub Issue を一切作成せず、validation issue 一覧を agent に差し戻す。orphan Issue は作られない。（検証方法：`an_incomplete_spec_creates_no_issue`）
- **AC-003**: **Format-quality validation 失敗**: H1 が title と一致しない / FR ID が連続していない場合、skill は同様に Issue 作成を中止し format-quality issue を差し戻す。（検証方法：AC-002 と同じ）
- **AC-004**: **create 成功 / edit 失敗 (部分成功 = recovery 必要)**: `gwtd issue spec create` は成功したが `--edit spec` が GitHub API 失敗等で失敗した場合、skill は作成された Issue 番号と再投入手順を含む recovery 報告を返す。完全な ABORT 状態にせず agent が次に取るべき action を明示する。
- **AC-005**: **Lifecycle 連動**: skill 起動時 `gwtd register start --spec-title <t>`、各 milestone で `gwtd register phase --label <validation|create|edit|roundtrip>`、完了時 `gwtd register complete --spec <n>`、中断時 `gwtd register abort --spec <n|null> --reason <text>` を呼び、Stop-block hook がアクティブ中の Stop を block する。
- **AC-006**: 仕様ファイルを持つリポジトリで設計を登録すると、`specs/<領域>/<仕様ID>.md` が 1 つ増えた PR ができ、`gwt-spec` Issue は作られない（検証方法：登録の試行の記録と PR の差分の確認）（v2 で追加）。
- **AC-007**: 登録時チェックに通らない仕様ファイルでは PR が作られず、通らなかった項目が返る（検証方法：必須見出しを欠いたファイルでの登録の試行）（v2 で追加）。
- **AC-008**: 仕様ファイルを持たないリポジトリでは、登録は従来どおり `gwt-spec` Issue になる（検証方法：`specs/` の無いリポジトリでの登録の試行）（v2 で追加）。
- **AC-009**: `cargo test -p gwt-github spec_validate::` または `gwt-skills spec_format::` が GREEN (5+ unit tests: 正常 / title 不正 / 欠損 section / FR 不在 / `[NEEDS CLARIFICATION]` 含有)（原典の成功基準 1。元は ID なし、転記時に付番）
- **AC-010**: `cargo test -p gwt --test skill_register_spec_lifecycle_test` が GREEN (state file 書き込み + Stop-block 連動)（原典の成功基準 2。元は ID なし、転記時に付番）
- **AC-011**: `cargo clippy --all-targets --all-features -- -D warnings` が CLEAN（原典の成功基準 3。元は ID なし、転記時に付番）
- **AC-012**: `cargo fmt --check` が CLEAN（原典の成功基準 4。元は ID なし、転記時に付番）
- **AC-013**: `pnpm lint:skills` が新 SKILL.md frontmatter で通過（原典の成功基準 5。元は ID なし、転記時に付番）
- **AC-014**: 手動 E2E: dummy SPEC body を register-spec 経由で作成 → `gwtd issue spec <n>` で 7 section が読める → Issue close で完結（原典の成功基準 6。元は ID なし、転記時に付番）
- **AC-015**: gwt-discussion の Action Bundle から "Register Spec" を選択して end-to-end フローが回ること（原典の成功基準 7。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：「Register Spec」を受けるスキルは `gwt-register-spec` ではなく `gwt-register-issue` で、`gwt-discussion` から選んで最後まで進めることは変わらない。FR-010）
- **AC-016**: markdownlint / commitlint クリーン（原典の成功基準 8。元は ID なし、転記時に付番）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- スキルシステムとフック（`skill-system-and-hooks`、#1935）：lifecycle CLI pattern（FR-014p/q/r）と skill 配布機構の owner。FR-006 / FR-009 はその上に構築される。
- 仕様のファイル管理（`spec-management`、#8148）：仕様ファイルの置き場・形式・変更手続きの owner。FR-015〜FR-019 はこの仕様の形式と手続きに従う（v2 で追加）。

## 設計

原典の実装境界（2026-07-28 コメントの要約）：

- `spec_validate` ライブラリは当初 orphan（未配線）であり、配線に際して FR-013 の扱いを経路別に分けた（create 前段＝hard fail 維持、edit 経路＝warn-only）。
- 検証ルール本体は保全対象であり、配線変更でルールを弱めない。
- SPEC #3060（未転記）との整合が実装時の境界として原典に記録されている。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2784 から転記。2026-07-28 コメントによる FR-013 の経路別扱い（edit は warn-only、create 前段は hard fail 維持）を差異注記として記録した。
- v2 r1（2026-12-07）：登録先に仕様ファイルを追加（FR-015〜FR-020、AC-006〜AC-008）。依存に spec-management を追加。根拠：オーナー決定（2026-12-07、登録スキルをファイル方式へ書き換える）、spec-management（#8148）。Issue 方式の契約は他プロジェクト向けに残した。
- v3 r1（2026-12-09、#8149）：原典（Issue #2784 の本文の spec）と箇条単位で照合した。AC-001〜AC-005 は原典の受け入れシナリオ 1〜5 と内容が合っていなかった（シナリオ 3「Format-quality validation 失敗」とシナリオ 5「Lifecycle 連動」が別の内容に置き換わっていた）ため、原典の文面へ差し替えた（5 件）。振る舞いの節のシナリオ 1〜5 も同じ理由で原典の文面にした。原典の成功基準 8 件を AC-009〜AC-016 として、原典の Out of Scope (v1) の 6 項目を対象外へ、原文のまま追加した。FR と v2 の行は変更なし。
- v4 r1（2026-12-25、#8149）：意味変更。仕様 PR の自動マージについて、FR-019 をオーナー裁定（2026-12-10、2026-12-13 の裁定34）に合わせた。
- v5 r1（2026-12-26、#8149）：意味変更。無くなったスキル gwt-register-spec の後継を明記した。文面は変えていない。
- v6 r1（2026-12-27、#8149）：意味変更。欠けた仕様を断る所を、gwtd の `issue.spec.create` に置いた（FR-013、AC-002、AC-003）。
- v6 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、置き換えの印を付けた（AC-001、AC-015）。
