---
id: self-improvement-feedback-loop
title: Self-Improvement Feedback Loop（自己改善ループ）
area: core
version: 1
revision: 1
status: retired
depends_on: []
issues:
  - 3164
supersedes_issues:
  - 3164
---

# Self-Improvement Feedback Loop（自己改善ループ）

> 転記注記: 原典は Issue #3164 のコメント格納型 SPEC（コメント ID 4898984616、2026-07-07 投稿の spec artifact。契約 artifact は同 Issue コメント ID 4955040070）。原典の FR-001〜FR-042・AS-1〜AS-29・SC-001〜SC-017 を転記し、AS は AC-001〜AC-007・AC-023〜AC-025・AC-026〜AC-038・AC-041〜AC-043 へ、SC は AC-008〜AC-022・AC-039〜AC-040 へ、Retirement Addendum の AC-R1〜AC-R8 は AC-044〜AC-051 へ対応付けた（対応表は specs/MIGRATION.md）。**状態注記**: 本 SPEC は 2026-09-05 の Retirement Addendum（ユーザー裁定「Self-Improve は product feature ではない」）により improvement subsystem 全体の削除と人手 intake への置換が決定し、SC-005〜SC-015・2026-07-07／07-13／07-29 addendum の要件・FR-025／FR-039 の producer registry が失効した。存続する正本は削除の受け入れ基準（AC-044〜AC-051）のみであり、本ファイルは履歴として保持する retired 仕様である。Issue は 2026-09-06 に配信完了として close された。**原典欠落注記**: 2026-07-07 Addendum の FR-018 は原典の投稿時点で本文中間が欠落しており（truncation marker が原典に含まれる）、FR-019〜FR-024 の定義は原典に存在しない（参照のみ）。欠落はそのまま記録する。

## 目的と対象範囲

gwt が agent の作業中に検出した gwt 自身の摩擦・契約違反・workflow 失敗を、自由文の自己申告ではなく型付きの Improvement Candidate として捕捉し、重複排除・証拠ゲート付きの Owner Resolution（GitHub Issue への自動解決）・Improvement Inbox による可視化までを閉ループ化する。これにより「同じ摩擦が何度も繰り返されるが学習されない」状態を解消する。

対象範囲:

- Improvement Candidate の型付きモデル、repo-scoped store、dedupe
- Promotion Eligibility と Durable Owner Resolution（Issue の作成・更新・リンク）
- Owner Projection（Board / Inbox 向けの sanitized 表示）
- Improvement Inbox（GUI）と `improvement.*` JSON ops
- direct な `gwt-self-improvement-stop` hook による bounded な完了ゲート

## 対象外

- agent の自由文セッション transcript のスキャンによる候補生成（transcript keyword ベースの producer は 2026-07-31 正式 Amendment で superseded）
- managed hook failure の producer 自体（#3393 が owner。本 SPEC は consumer 側の契約を所有）
- managed hook の lifecycle 管理（#3248 が owner）
- Monitor queue の優先表示（#3165 が owner。本 SPEC の sanitized Owner Projection をデータ源として消費）
- `memory.add`（自己改善ループとは独立に存続）

## 用語

- **Improvement Candidate**: gwt が捕捉した改善候補。型付きフィールド（source / classification / confidence / fingerprint / evidence）を持つ
- **Improvement Fingerprint**: 候補の同一性キー。source + workflow + failure code + target artifact + 正規化された workflow contract revision + normalized blocker から導出される
- **Promotion Eligibility**: 候補が Owner Resolution の対象になる条件（deterministic は 1 件、interpretive は異なる 2 session）
- **Owner Resolution**: 候補を akiojin/gwt の GitHub Issue へ解決（作成・更新・リンク）する処理
- **Durable Owner**: 候補の受け皿となる GitHub Issue（永続的な所有者）
- **Owner Projection**: Board / Inbox 表示用の sanitized な候補表現（raw evidence・private path・secret を含まない）
- **Improvement Inbox**: GUI 上の候補一覧 surface

## 振る舞い

- agent の Stop 時、未解決の高確度候補があれば direct Stop hook が bounded にブロックし、候補の提示と resolution を促す
- 候補は発生のたびに dedupe され、occurrences と last_seen が更新される（同一 fingerprint の重複行は作らない）
- Promotion Eligibility を満たした候補は、証拠ゲートを通れば人手承認なしに Owner Resolution が走り、Durable Owner（Issue）へ接続される
- 証拠不足・曖昧な候補は `needs-evidence` または `blocked` に留まり、勝手に Issue 化されない
- Inbox では候補の状態・発生回数・owner リンクが確認でき、owner は候補を抑制（suppress）できる
- 2026-09-05 以後の振る舞い（Retirement）: subsystem は削除され、gwt 自体の摩擦・機能ギャップは Board で PM へ報告し、PM が `gwt-register-issue` で起票する人手経路に置換される

## 機能要件

### 基本ループ（2026-07-07 本文）

- FR-001: gwt は Improvement Candidate を型付きレコードとして表現しなければならない。必須フィールドは `id`、`repo_key`、`source`、`workflow`、`failure_code`、`target_artifact`、`classification`、`confidence`、`fingerprint`、`evidence_summary`、`occurrences`、`first_seen_at`、`last_seen_at`、`status` とする
- FR-002: Improvement Candidate の `source` は `manual`、`agent-failure`、`workflow-gate`、`managed-hook`、`pm-observation` のいずれかでなければならない
- FR-003: `classification` は `gwt-caused`、`external`、`ambiguous` のいずれかでなければならない
- FR-004: `confidence` は `high`、`medium`、`low` のいずれかでなければならない
- FR-005: gwt は Improvement Fingerprint を、source、workflow、failure code、target artifact、正規化された workflow contract revision、正規化された blocker identity から導出しなければならない。自由文のタイトルや raw な transcript テキストを fingerprint に使ってはならない
- FR-006: gwt は repo-scoped な Improvement Candidate store を保持し、候補の作成・更新・取得・一覧・抑制（suppress）ができなければならない
- FR-007: gwt は候補の登録時に fingerprint で dedupe し、既存候補があれば新規行を作らず occurrences を増やし last_seen_at を更新しなければならない
- FR-008: gwt は候補の証拠を sanitize しなければならず、store と Owner Projection に raw な transcript 全文、private な絶対パス、secret らしき文字列を含めてはならない
- FR-009: gwt は候補ごとに Promotion Eligibility を評価しなければならない。deterministic な typed violation は distinct occurrence 1 件で eligible、agent の解釈に依存する候補は同一 fingerprint で異なる 2 session の発生が必要である
- FR-010: gwt は eligible な候補について Durable Owner Resolution を実行し、akiojin/gwt の Issue を検索して、一致する open Issue があればリンクし、なければ作成し、既にリンク済みなら更新しなければならない
- FR-011: Owner Resolution は冪等でなければならない。再実行しても重複 Issue を作らず、候補と owner のリンクは安定する
- FR-012: gwt は Owner Resolution の結果（created / linked / updated / skipped と理由）を候補に記録しなければならない
- FR-013: gwt は候補の sanitized な Owner Projection を Board と Improvement Inbox に提供しなければならない。Projection は status、classification、confidence、occurrences、owner リンク、次アクションを含む
- FR-014: gwt は Improvement Inbox を GUI に提供し、候補の一覧・状態・owner を表示しなければならない
- FR-015: gwt は `improvement.list`、`improvement.get`、`improvement.suppress` 等の `improvement.*` JSON ops を gwtd 経由で提供しなければならない
- FR-016: gwt は direct な `gwt-self-improvement-stop` hook を提供し、Stop 時に未解決の高確度候補がある場合に限り bounded にブロックしなければならない
- FR-017: Stop hook は fail-closed の例外（integrity 違反等）に限定してブロックし、通常の候補提示は resolution の実行を妨げてはならない

### 2026-07-07 Addendum: Workflow Failure Auto-Capture

- FR-018: gwt は hook/policy コード向けの内部ヘルパーを公開し、高確度の workflow contract violation を、手動報告と同じ検証・sanitize・dedupe・store・Board-status 経路で capture できなければならない（原典注記: 本 FR は原典の投稿時点で本文中間が欠落している。欠落箇所には workflow gate 連携と #3248 側 addendum への owner 委譲の記述があったことが残存文から読み取れるが、原文の復元はしない）。FR-019〜FR-024 の定義は原典に存在しない

### 2026-07-13 Addendum: Evidence-Gated Unattended Durable Owner Resolution

- FR-025: gwt は typed eligibility を維持しなければならない。deterministic な候補は 1 件で、解釈依存の候補は異なる 2 session の発生で eligible になる（2026-09-05 Retirement で producer registry としては失効）
- FR-026: gwt は候補の status を `new`、`needs-evidence`、`eligible`、`resolving`、`resolved`、`blocked`、`suppressed` の範囲で管理しなければならない
- FR-027: gwt は Owner Resolution の前に Typed Failure Evidence の十分性を検証しなければならない。証拠が不足する候補は `needs-evidence` に留める
- FR-028: gwt は Owner Resolution の対象 repo を akiojin/gwt に固定し、他 repo への Issue 作成を行ってはならない
- FR-029: gwt は Owner Resolution で Issue を作成する際、候補の sanitized な要約・分類・証拠サマリ・fingerprint を本文に含め、raw evidence を含めてはならない
- FR-030: gwt は Owner Resolution の同時実行を候補単位で直列化し、並行 create による重複 Issue を防がなければならない
- FR-031: gwt は Owner Resolution の失敗を候補に記録し、再試行可能な状態に留めなければならない
- FR-032: gwt は候補の occurrences と session 情報を保持し、eligibility 判定に使わなければならない
- FR-033: gwt は Owner Projection に owner の Issue 番号・URL・状態を含めなければならない
- FR-034: gwt は Stop hook の判断に Owner Resolution の結果を使い、resolution 済み候補ではブロックしてはならない
- FR-035: gwt は Improvement Inbox に候補の eligibility と resolution 状態を表示しなければならない
- FR-036: gwt は決定論的 producer の registry を持ち、producer ごとの capture 経路を型付きで定義しなければならない（最初の producer は #3248 P7A intake gate。2026-07-31 Amendment で transcript ベース producer は superseded、2026-09-05 Retirement で registry は失効）
- FR-037: gwt は候補 capture 時に contract revision を記録し、契約改訂後の fingerprint 混同を防がなければならない
- FR-038: gwt は候補の suppress を owner 操作として提供し、抑制された候補は resolution 対象から外さなければならない
- FR-039: gwt は bounded な Owner Resolution を提供し、1 回の resolution で扱う候補数と処理に上限を設けなければならない（2026-09-05 Retirement で失効）
- FR-040: gwt は Owner Resolution の監査記録（いつ・どの候補が・どの Issue に・どう解決されたか）を残さなければならない
- FR-041: gwt は sanitized Owner Projection を下流（#3248 の deny content 連携、#3165 の queue 可視化）のデータ源として提供しなければならない
- FR-042: gwt は `improvement.*` ops の入力検証を行い、不正な候補 ID や状態遷移を拒否しなければならない

## 受け入れ基準

### 基本ループ（原典 AS-1〜AS-7・SC-001〜SC-017）

- AC-001:（原典 AS-1）agent の作業中に gwt-caused の摩擦が発生したとき、型付きの Improvement Candidate として store に記録される
- AC-002:（原典 AS-2）同じ fingerprint の摩擦が再発したとき、新規候補は作られず既存候補の occurrences が増える
- AC-003:（原典 AS-3）候補の証拠に secret や private path が含まれていたとき、sanitize されて store と Projection に残らない
- AC-004:（原典 AS-4）eligible な候補について Owner Resolution が走り、Durable Owner（Issue）が作成またはリンクされる
- AC-005:（原典 AS-5）証拠不足の候補は Issue 化されず `needs-evidence` に留まる
- AC-006:（原典 AS-6）Improvement Inbox に候補と owner リンクが表示される
- AC-007:（原典 AS-7）未解決の高確度候補がある Stop では hook がブロックし、解決済みではブロックしない
- AC-008:（原典 SC-001）候補レコードが必須フィールドを全て持つ
- AC-009:（原典 SC-002）fingerprint が自由文に依存せず決定的に導出される
- AC-010:（原典 SC-003）dedupe により同一 fingerprint の行が 1 つに保たれる
- AC-011:（原典 SC-004）sanitize が secret・private path・raw transcript を除去する
- AC-012:（原典 SC-005）Promotion Eligibility の判定が deterministic／interpretive で異なる（Retirement で失効）
- AC-013:（原典 SC-006）Owner Resolution が冪等である（Retirement で失効）
- AC-014:（原典 SC-007）Owner Resolution の結果が候補に記録される（Retirement で失効）
- AC-015:（原典 SC-008）Owner Projection に raw evidence が含まれない（Retirement で失効）
- AC-016:（原典 SC-009）Inbox が候補の状態と owner を表示する（Retirement で失効）
- AC-017:（原典 SC-010）`improvement.*` ops が候補の取得・一覧・抑制を提供する（Retirement で失効）
- AC-018:（原典 SC-011）Stop hook が bounded にブロックする（Retirement で失効）
- AC-019:（原典 SC-012）Stop hook が fail-closed 例外以外で完了を妨げない（Retirement で失効）
- AC-020:（原典 SC-013）候補 store が repo 単位で分離される（Retirement で失効）
- AC-021:（原典 SC-014）suppress された候補が resolution 対象から外れる（Retirement で失効）
- AC-022:（原典 SC-015）Owner Resolution の対象 repo が akiojin/gwt に固定される（Retirement で失効）

### 2026-07-07 Addendum（原典 AS-8〜AS-10）

- AC-023:（原典 AS-8）workflow gate が高確度の契約違反を検出したとき、`source:agent-failure` の候補が自動 capture される
- AC-024:（原典 AS-9）capture された候補は Stop hook の判断より前に Owner Resolution の評価を受ける
- AC-025:（原典 AS-10）十分な Typed Failure Evidence を持つ workflow failure 候補は人手承認なしに Durable Owner へ解決され、不適格な候補は `needs-evidence`／`blocked` に留まる

### 2026-07-13 Addendum（原典 AS-14〜AS-26・SC-016〜SC-017）

- AC-026:（原典 AS-14）deterministic な候補は 1 件の発生で eligible になる
- AC-027:（原典 AS-15）解釈依存の候補は異なる 2 session の発生で eligible になる
- AC-028:（原典 AS-16）証拠不足の候補は resolution されず理由が記録される
- AC-029:（原典 AS-17）Owner Resolution が既存 open Issue を見つけた場合、新規作成せずリンクする
- AC-030:（原典 AS-18）Owner Resolution が並行実行されても重複 Issue が作られない
- AC-031:（原典 AS-19）resolution の失敗が候補に記録され再試行できる
- AC-032:（原典 AS-20）作成される Issue 本文に raw evidence が含まれない
- AC-033:（原典 AS-21）Owner Projection に owner の Issue 情報が含まれる
- AC-034:（原典 AS-22）resolution 済み候補では Stop hook がブロックしない
- AC-035:（原典 AS-23）Inbox に eligibility と resolution 状態が表示される
- AC-036:（原典 AS-24）contract revision の異なる候補が混同されない
- AC-037:（原典 AS-25）suppress 操作が候補を resolution 対象から外す
- AC-038:（原典 AS-26）不正な ops 入力が拒否される
- AC-039:（原典 SC-016）bounded resolution の上限が守られる
- AC-040:（原典 SC-017）resolution の監査記録が残る

### 2026-07-29 Addendum: managed-hook.failure Producer Boundary（原典 AS-27〜AS-29）

- AC-041:（原典 AS-27）`managed-hook.failure` の typed event が候補として capture される
- AC-042:（原典 AS-28）producer boundary が transcript keyword に依存しない
- AC-043:（原典 AS-29）producer の失敗が capture 本体の処理を妨げない

### 2026-09-05 Addendum: Retirement（原典 AC-R1〜AC-R8、存続する正本）

- AC-044:（原典 AC-R1）`crates/gwt/src/cli/improvement*.rs`、`cli/hook/gwt_self_improvement_stop.rs`、`web/improvement-inbox-surface.js` が存在せず、`grep -rn "improvement" crates/gwt/src crates/gwt/web crates/gwt-skills/src` が無関係語を除き 0 件である
- AC-045:（原典 AC-R2）gwtd に `improvement.list` を送ると既存の unknown-subcommand 経路で拒否される（新しい拒否コードは作らない）
- AC-046:（原典 AC-R3）`.claude/settings.json`／`.codex/hooks.json` に `gwt-self-improvement-stop` が無く、`gwtd hook gwt-self-improvement-stop` が unknown として扱われる
- AC-047:（原典 AC-R4）`execution_control_stop_check` の integrity 違反ブロックと `execution_state` の settlement 拒否が、削除前と同じ理由文と repair guidance で発火する（候補 capture の note だけが消える）
- AC-048:（原典 AC-R5）`provider_hooks` が生成する OpenCode／Hermes／OpenClaw の hook に `gwt-self-improvement-stop` が含まれない
- AC-049:（原典 AC-R6）`index.html` に `data-preset="improvement"` が無く、`socket-receive-dispatcher.js` の許可イベントに `improvement_*` が無く、Playwright headed（dark／light）でプリセット一覧に Improvement が出ず console／page error が無い
- AC-050:（原典 AC-R7）AGENTS.md と `coordination_guidance.rs` に Board → PM → `gwt-register-issue` の起票経路が明文化され、generated `gwt-coordination` SKILL.md に反映される
- AC-051:（原典 AC-R8）`cargo test -p gwt-core -p gwt --all-features`、`cargo test -p gwt-skills`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo doc --workspace -D warnings`、`cargo fmt --check`、frontend unit テストが GREEN で、カバレッジ 90% 以上を維持する

## 非機能要件

- NF-001: 候補 capture と Owner Resolution は agent の通常作業をブロックしてはならない（Stop hook の bounded なブロックを除く）
- NF-002: store と Projection のいずれにも secret・private path・raw transcript を保持してはならない
- NF-003: Owner Resolution は冪等かつ候補単位で直列化されなければならない

## 依存仕様

- #3393（managed hook failure の producer。本 SPEC は consumer 契約を所有）
- #3248（managed hook lifecycle。連携契約は managed-hooks-v2 を参照）
- #3165（Monitor queue の反復 blocker 可視化。本 SPEC の Owner Projection を消費）
- #3245（lane 廃止。候補 capture は全セッション同一ポリシーへ収斂。intake-lane-removal を参照）
- いずれも本ファイルの depends_on には含めない（producer／consumer の連携であり、形式的な依存ではないため）

## 設計

Retirement の削除対象（原典 2026-09-05 Addendum）:

- Rust: `crates/gwt/src/cli/improvement*.rs`（25,249 行規模の subsystem）、`cli/hook/gwt_self_improvement_stop.rs`、関連テスト（`tests/improvement_cli_test.rs` 等の self-improvement 系）
- Web: `improvement-inbox-surface.js`、`index.html` の improvement プリセット、`app.js`／`socket-receive-dispatcher.js` の improvement state・event、`styles/app.css` の improvement ルールと関連テスト
- 委託 hook: `.claude/settings.json`／`.codex/hooks.json` の `gwt-self-improvement-stop` エントリ
- 触らないもの: `gwt-github` の `OwnerRepositoryClient`／`OwnerMutationError`（Issue Monitor の auto-claim が共用）、Issue Monitor／autonomous mode、`memory.add`

置換（運用規範）: AGENTS.md「エージェント運用原則」に「gwt 自体の摩擦・機能ギャップは Board で PM に報告し、PM が `gwt-register-issue` で起票する。agent は自分で upstream に Issue を作らない」を追記し、operational な本文は `crates/gwt-skills/src/coordination_guidance.rs` に置いて generated `gwt-coordination` SKILL.md へ配信する。

関連する失効連携: #3248 の LaneProfile `policy_flags` から `self_improvement_stop`／`self_improvement_capture` を除去（#3248 FR-018、AS-13／AS-14 失効）。#3950 は対象テストが削除に含まれるため Retirement 作業のマージで解消。#3393 は `managed-hook.failure` producer の consumer が無くなる。

## 変更履歴

- 2026-12-04: Issue #3164 から転記（version 1, revision 1）。Retirement Addendum により retired として登録
