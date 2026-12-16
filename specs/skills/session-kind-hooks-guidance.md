---
id: session-kind-hooks-guidance
title: session-kind 別 managed hooks/guidance — Intake(計画)/Execution(実行) 出し分け
area: skills
version: 1
revision: 1
status: retired
depends_on:
  - skill-system-and-hooks
issues:
  - 3247
supersedes_issues:
  - 3247
---

# session-kind 別 managed hooks/guidance — Intake(計画)/Execution(実行) 出し分け

> 転記注記：出典は Issue #3247 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型。本文末尾の tasks 節と実装ステータス記録は転記対象外）。受け入れシナリオ 1〜5 を AC-001〜AC-005 へ、成功基準 5 項目を AC-006〜AC-010 へ対応づけた。FR-001〜FR-005 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。
>
> 状態注記（retired の根拠）：本 SPEC は FR-001〜FR-004 の実装が develop v9.69.1 で確認され delivered として close された（2026-07-28）。しかし同日、ユーザー判断により Intake/Execution の行動レーンそのものが廃止され（intake-lane-removal（#3245）、PR #3429 で lane と session-kind の機構ごと削除）、本 SPEC の成果物の大半が撤去対象になった。原典の superseding note（2026-07-28）が FR ごとの obsolete 判定を記録しているため、本ファイルは status: retired として転記する。reopen はしない（原典明記）。

## 目的と対象範囲

SPEC-3245（旧本文）で gwt の作業モデルを 2 レーン（**Curate**=Intake/計画、**Execute**=Workspace/実行）に再整理した。Intake session は branchless な ephemeral worktree（SPEC-3214）で「登録・議論・計画」だけを行い Work を生成しない。Execute session（Issue Monitor 起動含む）は branch を持ち producing-work（実装・検証・PR）を行う。

しかし当時の managed asset materialization は session の種別を一切区別しなかった。`refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode`（`crates/gwt/src/managed_assets.rs:42`）は `agent_id` と codex hook discovery mode だけで分岐し、全 worktree に同一の skills / hooks / coordination guidance / `settings.local.json` を配布していた。加えて coordination guidance の canonical source（`crates/gwt-skills/src/coordination_guidance.rs`）は producing-work 中心で、「current task / summary / next action / focus が変わったら `workspace.update`（Work state = purpose/current_focus）を更新せよ」と指示しており、Work を生成しない Intake session には不適切だった。

さらに launch は `GWT_SESSION_ID` を子プロセス env に export するが、session の種別（intake / execution）を示す signal を一切 export せず、hook 側は session 種別で分岐する手段を持たなかった。

本 SPEC は、session kind に応じて managed hooks と coordination guidance を出し分ける cross-cutting な仕組みを owner した。

## 対象外

原典の Out of Scope をそのまま保持する：

- 2 レーンの**入口再整理**そのもの（SPEC-3245 が owner）。
- intake ephemeral worktree の基盤（SPEC-3214 が owner。`LaunchConfig.is_ephemeral` は実装済みで本 SPEC はそれを消費するのみ）。
- Issue Monitor の実行ロジック / 自動化ゲート（SPEC-3165 / SPEC-3200）。
- intake 専用の reduced skill set（deferred。noise が顕在化したら別途検討）。**2026-07-28 訂正: SPEC #3248 FR-011 として実装済みのため、この Out of Scope 宣言は superseded。さらにその FR-011 自体も lane 廃止で消滅した（変更履歴参照）。**
- 用語のリネーム（Workspace/Work/Session 等、2026-06-12 ruling）— 本 SPEC は既存語彙を使う。

## 用語

- **session kind**: 起動された agent session の役割区分。`intake`（Curate レーン・ephemeral worktree・Work 非生成・登録/議論/計画）と `execution`（Execute レーン・branch worktree・producing-work・実装/検証/PR）の 2 値。
- **GWT_SESSION_KIND**: launch が子プロセス env に export する session kind signal。値は `intake` または `execution`。`LaunchConfig.is_ephemeral`（SPEC-3214）由来。未設定（旧 launch / 既存 worktree）は `execution` とみなす。
- **lane-specific guidance**: session kind に応じて選択される coordination guidance。intake variant は Work-state 更新指示（`workspace.update`）を含まず curation を枠づけする。execution variant は現行 producing-work guidance。
- **lane-specific hooks**: session kind に応じて挙動を変える managed hooks。producing-work 専用の stop-check / reminder は intake で発火させない。workflow-policy（実装ブロック）は両 kind で適用する。
- **coordination guidance canonical source**: `crates/gwt-skills/src/coordination_guidance.rs`（SPEC-1935）。generated guidance（`.claude`/`.codex` の gwt-coordination SKILL.md）と managed hook reminder（board_reminder）の唯一の正本。

## 振る舞い

- **Intake agent** として、登録・議論・計画にガイドされる。Work を生成しないのに Work state 更新（`workspace.update`）を求められない。実装は SPEC/Issue owner が確定するまでブロックされてよい。
- **Execution agent** として、producing-work のフル guidance / hooks（Work state 維持・Board 協調・build/verify/PR gate）を従来どおり受け取る。
- **保守者** として、coordination guidance の正本を 1 箇所（`coordination_guidance.rs`）に保ちつつ lane で出し分ける。複製ドリフト（SPEC-1935）を再発させない。
- エッジケース：`GWT_SESSION_KIND` が空文字 / 未知値 → `execution` に倒す（fail-safe：既知の producing-work 挙動）。既存の execution worktree に intake guidance が残留するケースは発生しない（materialization は launch ごとに再生成）。Issue Monitor 起動の execution session も branch 起動であり `execution` 扱い。

## 機能要件

- **FR-001**: launch は `LaunchConfig.is_ephemeral` から導出した `GWT_SESSION_KIND`（`intake` | `execution`）を agent 子プロセス env に export しなければならない。未設定は `execution` とみなす。
- **FR-002**: materialization は session kind に応じた coordination guidance を選択しなければならない。intake variant は `workspace.update` の Work-state 更新指示を含まず curation を枠づけする。execution variant は現行 producing-work guidance を維持する。正本は `coordination_guidance.rs` 1 箇所に保ち、lane 差はパラメータ化で表現する（複製しない）。
- **FR-003**: managed hooks は `GWT_SESSION_KIND` で挙動を分岐しなければならない。producing-work 専用の stop-check / reminder は intake session で発火させない。workflow-policy（owner 未確定時の実装ブロック）は両 kind で適用する。
- **FR-004**: signal 不在 / 未知値は `execution`（現行 producing-work 挙動）に既定フォールバックしなければならない。既存 worktree は次回 launch 時の再 materialization で lane 整合させる。
- **FR-005**: skill 集合は全 kind に全配布のまま（無害）とし、lane の強調は guidance で行う。intake 専用の reduced skill set は本 SPEC の対象外（deferred）とする。
  - **2026-07-28 訂正**（原典注記）: 本項は現行 develop（v9.69.1）と矛盾する。intake 専用 reduced skill set は SPEC #3248 の LaneProfile（`crates/gwt-skills/src/lane.rs:109` の `reduced_skill_set: true`）として実装済みで、`crates/gwt/src/managed_assets.rs:126-133` と `crates/gwt-skills/src/distribute.rs` の `CURATION_EXCLUDED_SKILLS` が curation set を実際に絞っている。本 FR の deferral 宣言は SPEC #3248 FR-011 に置換されたものとして読むこと。

状態注記（2026-07-28 superseding note による FR ごとの最終状態）：FR-001 は obsolete（env ごと削除）、FR-002 は obsolete（単一 guidance へ統合）、FR-003 は obsolete（分岐を全廃）、FR-005 は obsolete（reduced_skill_set が撤去され、全配布が唯一の挙動になる）、FR-004 は vacuous（分岐が無くなるため）。撤去されない成果として、「env は配線漏れに脆い」という教訓が残る（本 SPEC は実際に production 未配線の BLOCKER を踏んだ。signal export の production 配線先は `app_runtime/launch.rs` の `spawn_agent_window_async` であり、`prepare.rs` は production caller の無い別経路だった）。

実装記録（原典 tasks 節・実装ステータスより）：SessionKind は依存方向のため `crates/gwt-skills/src/session_kind.rs` に配置された。close 時の確認位置：FR-001 は `crates/gwt/src/app_runtime/launch.rs:1754-1760`、FR-002 は `crates/gwt-skills/src/coordination_guidance.rs:426`、`:440-473`、FR-003 は `board_reminder/mod.rs:535-539`、`skill_build_spec_stop_check.rs:35-38`、`gwt_self_improvement_stop.rs:30-38`、`hook/context.rs:30-34`、FR-004 は `crates/gwt-skills/src/session_kind.rs:64-69`。既知 residual（accepted）として、intake でも base `user_prompt_reminder` の一文が workspace.update に言及する点が据え置かれた（AS-2 は SKILL.md チャネル限定）。

## 受け入れ基準

- **AC-001**: signal export — Given ephemeral intake launch（`LaunchConfig.is_ephemeral == true`）, When agent プロセスが起動される, Then 子プロセス env に `GWT_SESSION_KIND=intake` が設定される。非 ephemeral launch では `GWT_SESSION_KIND=execution` が設定される（原典 受け入れシナリオ 1）。
- **AC-002**: lane 別 guidance（intake）— Given intake session の worktree に materialize された coordination guidance, When その内容を検査する, Then `workspace.update` による Work-state 更新指示を含まず、curation（登録/議論/計画）を枠づけする文言を含む（原典 受け入れシナリオ 2）。
- **AC-003**: lane 別 guidance（execution 不変）— Given execution session の worktree, When coordination guidance を検査する, Then 現行の producing-work guidance と同一である（原典 受け入れシナリオ 3）。
- **AC-004**: lane 別 hook — Given intake session, When Stop / reminder hook が評価される, Then producing-work 専用の stop-check（build-spec 完了強制等）は発火せず、workflow-policy（owner 未確定時の実装ブロック）は適用される（原典 受け入れシナリオ 4）。
- **AC-005**: 後方互換 — Given `GWT_SESSION_KIND` が未設定または未知値の launch（旧 binary / 既存 worktree）, When materialization と hook が評価される, Then `execution`（現行 producing-work 挙動）に既定フォールバックし、既存テストが GREEN のまま（原典 受け入れシナリオ 5）。
- **AC-006**: テストが、intake session に materialize された coordination guidance に `workspace.update` の Work-state 更新指示が無いこと、execution guidance が現行と同一であることを証明する（原典 成功基準）。
- **AC-007**: テストが、launch が `is_ephemeral` に応じて `GWT_SESSION_KIND` を intake/execution で export すること、未設定時に execution へフォールバックすることを証明する（原典 成功基準）。
- **AC-008**: テストが、hooks が `GWT_SESSION_KIND` で分岐し、intake で producing-work 専用 stop-check が抑止され workflow-policy が維持されることを証明する（原典 成功基準）。
- **AC-009**: 後方互換：signal 不在で既存 execution 挙動が不変（既存 hook / guidance テストが GREEN）（原典 成功基準）。
- **AC-010**: 検証マトリクス（`cargo fmt` / `clippy -D warnings` / `cargo doc -D warnings` / `cargo test -p gwt-core -p gwt` / frontend unit / 該当時 Playwright）が全 PASS（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- skill-system-and-hooks（#1935、coordination guidance canonical source と managed hooks の owner）

その他の参照（front matter の depends_on には入れない）：intake-lane-removal（#3245、本 SPEC の前提だった 2 レーン入口再整理の owner であり、後に lane 廃止の owner になった）、autonomous-work-model（#3214、`LaunchConfig.is_ephemeral` の提供元）、managed-hooks-v2（#3248、lane 機構の継承先。関係は supersede ではなく delivered + 継承であり、今後 lane を追加する場合の参照先は #3248 の LaneProfile registry とされた——ただしその registry 自体も lane 廃止で消滅した）、issue-auto-improve-monitor（#3165）/ issue-monitor-autonomous-mode（#3200、対象外の参照）。close 時に未解決として切り出された #3377（managed asset の再 materialize が lane file を読まず env 依存。lane 廃止で moot だが Stage A のマージまでは実バグ）と #3379（board_reminder base text の lane 非依存。ただし前提が逆で、誤っているのは reminder ではなく intake guidance 側の `workspace.update` 禁止だったと訂正記録済み）は #3248 の配下で扱うとされた。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3247 から転記。受け入れシナリオ・成功基準へ AC 番号を対応づけた。delivered 後に lane 廃止で成果の大半が撤去されたため retired として転記した。
