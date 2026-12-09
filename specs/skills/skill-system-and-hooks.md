---
id: skill-system-and-hooks
title: スキルシステムとフック — 埋め込みスキル配布・managed hooks・guidance 生成
area: skills
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 1935
supersedes_issues:
  - 1935
  - 1927
---

# スキルシステムとフック — 埋め込みスキル配布・managed hooks・guidance 生成

> 転記注記：出典は Issue #1935 のコメントに再投稿された SPEC 本体（2026-11-04 再投稿、コメント issuecomment-6623555470 / 6623555809 / 6623556045。本文の節索引と一致することを確認済みで、これを登録済み現行版とする）。原典は本体（US-1〜US-6、FR-001〜FR-033 系、SC-001〜SC-022、NFR-001〜002）に多数の日付付き Update / Addendum が積み重なった形である。機能要件は原典 ID をすべて保持し原典の出現順に転記した（FR-001〜FR-107、FR-014 系・FR-033 系の枝番、FR-101〜FR-107、FR-HUX2-*、FR-HBIN-*、FR-BC-*、FR-PANE-*、FR-WHOOK-*、FR-DISCUSS-4956-*、FR-HBIN-5270-*、FR-4267-*、FR-PUBLISH-5609-*、FR-LC-*。原典の「FR-014e の例外」は契約の部分訂正としてその位置に転記）。成功基準・受け入れ基準（SC-*、SC-HUX2-*、SC-HBIN-*、SC-PANE-*、SC-WHOOK-*、SC-LC-*、チェック形式の AC-3839-H\* / AC-5270-\* / AC-R\*-5270 / AC-901〜907）は AC-001〜AC-107 へ通しで対応づけ、各行に原典 ID を併記した。チェック欄は持ち越さない。非機能要件 NFR-001〜002 と NFR-HBIN-001〜004 は NF-001〜NF-006 へ対応づけた。ID を持たない散文形式の追加要件（#4172、#4195、#4798、#3810 の各 Addendum）は FR-201〜FR-215 を転記時に付番した（対応は当該節に記載）。#4125 の FR-014r 明確化は新 ID を振らず FR-014r の注記として記録した。原典後半の配送証跡記録（2026-11-03 の各 finite slice 配送記録等）は要件ではないため転記対象外とし、状態注記に要約した。 追記（v1 r4）: 上の「原典 ID をすべて保持し」の記述に反して本ファイルに定義行が無かった原典（コメント 6623555470 / 6623555809）の 12 件を、原典の ID と文面のまま収録した。機能要件 9 件（FR-033h・FR-033i・FR-033j、FR-BC-001〜FR-BC-004、FR-HBIN-011・FR-HBIN-012）は原典の出現順の位置に置き、受け入れシナリオ 3 件（SC-033h・SC-033i・SC-033j）は AC への付け替えをせず、受け入れ基準の節の末尾に原典の節名の小見出しで置いた。同じ原典の節の AS-BC-1〜4（Browser-check Addendum の受け入れシナリオ）は収録していない。
>
> 差異注記（2026-07-28 supersession note、コメント c3）：FR-022 と FR-014s は SPEC #3273 により既に supersede されている。lane 依存の managed-hook 部分（intake completion stop-check、lane-based guidance selection、reduced skill set、lane-based code-edit guard）は lane 廃止により除去され、Stop チェーンは 8 段から 7 段になった。FR-033i の "Workspace" 語彙はユーザー向け概念についてのみ #3214 FR-036 に supersede される。あわせて、#3248 の FR-020〜023 は INTAKE_WORK_SECTION_EN にのみ存在し #3165 への移設が必要という注意が記録されている。これらは原文どおり転記したうえで本注記で示す。
>
> 委譲注記（2026-11-01 PM curation、コメント c4）：SPEC-3248 の現行 normative baseline は、managed-hook の配布と health/doctor 基盤を本仕様（SPEC-1935）へ明示的に委譲している。
>
> 状態注記：親 Issue #1935 は 2026-11-04 再投稿時点でも OPEN であり、有限 slice 単位で配送が進んでいる（LC source 配送、Codex doctor、Hook repair plan、T-HUX2-022、Hook Center 前提・設定 UI 等が 2026-11-03 に配送記録済み）。T-LC-908 の実 installed actor 受入は未実施として保持され、旧 #4735 / #3165 / #6576 の FAIL/UNKNOWN・期限・上限は解消済みにされていない。

## 目的と対象範囲

gwt バイナリへ埋め込まれたスキル bundle の Worktree への配布、managed な Claude/Codex hook 設定の生成と self-heal、方法論ベースのスキル群（gwt-discussion / gwt-plan-spec / gwt-build-spec / gwt-arch-review / gwt-register-issue / gwt-fix-issue / gwt-manage-pr / gwt-search / gwt-agent）の契約、Coordination Guidance の生成、managed hook の health/doctor 基盤、provider-scoped な managed asset materialization を定める。

## 対象外

- スキルの解釈そのもの（Claude Code / Codex の責務。FR-003）。
- Board / Workspace の operational content の正本（`crates/gwt-skills/src/coordination_guidance.rs` が正本で、本仕様はその生成・配布契約を持つ）。
- Runtime Daemon 本体（SPEC #2077 が owner。本仕様は移行中の outward surface 契約のみ）。
- #3534 の範囲外事項：Windows full-suite の既存失敗（#3453 が owner）。

## 用語

- **managed asset**：gwt が生成・再生成するスキル、コマンド、hook 設定、guidance ファイルの総称。
- **self-heal**：起動時・hook 発火時に既存 managed provider surface だけを現行形式へ再整合する処理。
- **stable fallback**：managed hook command が指す binary の解決規則（FR-HBIN-001）。worktree-local build を指さない。

## 振る舞い

- US-1: 起動時とエージェント起動時に埋め込みスキルを Worktree へ整合させる（P1、実装済み）。
- US-2: ユーザー hook を保持しつつ管理対象 Claude/Codex hook 設定を生成する（P1、実装済み）。
- US-3: 方法論ベースのスキル統合（P1、実装済み）。22 スキルを 9 方法論ベーススキルへ統合する。
- US-4: 設計フェーズへの DDD 統合（P1、実装済み）。
- US-5: アーキテクチャフィードバックループ（P1、実装済み）。
- US-6: Skill-aware autonomous Stop-block（P1、実装済み）。
- US-7: Coordination Guidance Generator（2026-05-13 Update）。Board / Workspace operational body の正本は coordination_guidance.rs の SKILL_BODY_EN で、生成 SKILL.md として両 provider へ配布される。
- US-8: Keep managed-hook governance independent from worktree lifetime（2026-08-04 Update、Issue #3398、P0）。managed hook は worktree-local build ではなく stable fallback を指す。

### ID の無い追加要件（転記時付番）

2026-09-09 Addendum（入力遅延の診断、実行 owner #4172。受け入れ正本は #4172 AC-1〜6）：

- **FR-201**: Hook health は比較対象バイナリが未指定の場合、追跡済み設定かどうかの Git 照会を行わない。判定結果は従来と同一とする。比較対象がある場合の tracked/local 契約は維持する。（原典は ID なし。転記時に付番）
- **FR-202**: 入力停止の診断では WebSocket 受信から frontend handler 完了までの時間を queue wait と handler time に分ける。TerminalInput の直接 PTY 書き込み経路も受信から完了までを測り、既存の30ms閾値以上を構造化 WARN とする。入力本文・キー内容はログに含めない。（同上）
- **FR-203**: Active Work projection の hook health 集計時間と Work数を計測し、既存 GUI dispatch timing と相関できるようにする。ウィンドウ/ペイン数も frontend 計測に付与する。（同上）

Issue #4195 Addendum（fail-open browser-check preflight。受け入れ owner は #4195 AC-1〜5）：

- **FR-204**: The browser-check hook-repair and hook-audit gates must permit explicit managed hook failure state=fail-open while preserving diagnostic evidence.（原典は ID なし。転記時に付番）
- **FR-205**: Unresolved/fail-closed failures and other existing blocking issues must still reject startup and display state.（同上）
- **FR-206**: Regression coverage must execute the actual skill shell gates with fail-open evidence and blocking evidence.（同上）
- **FR-207**: AC-5 verification must distinguish daemon subscriber reconnect from the GUI-owned live-forward HTTP endpoint; do not redesign forwarding based on an unproven daemon dependency.（同上）

Issue #4125 Addendum（build lifecycle owner parameter alignment）：FR-014r の明確化として、すべての build.start / build.phase / build.complete / build.abort operation は gwt-spec ラベルに関わらず params.spec を owner Issue 番号として使う。同じ owner が lifecycle を通じて保持され、並行する task parameter は導入しない。ownerless standalone task は Issue 紐づき build lifecycle を呼ばず Issue 番号を捏造しない。受け入れは #4125 AC-1〜3。

Issue #4798 Addendum（Codex hook trust の一致と回収。実行 owner は #4798、AC-1〜7 を受け入れ正本とする）：

- **FR-208**: 現行 Codex CLI の隔離実測で trust identity を確定し、gwt の登録値を一致させる。（原典は ID なし。転記時に付番）
- **FR-209**: 生成 command の厳密一致による所有判定と user opt-out を維持し、disk hook 設定の変更を再登録へ反映する。（同上）
- **FR-210**: managed worktree の既存 trust revoke/cleanup 経路で、その worktree 固有の hook trust を回収できること。既に path が消失した対象も扱い、別 worktree / root checkout の hook state は保持する。（同上）
- **FR-211**: 不一致診断は key と expected/stored hash を示し、既存 launch error_message 経路に載せる。（同上）
- **FR-212**: 1万件規模の config、再登録、回収、不一致を CLI 非依存の回帰試験で検証する。生成 command 本体と他 provider は対象外。AC-2 明確化：Codex の hook trust key は発見パスの絶対・字句正規化表記を使い、symlink を canonicalize しない。（同上）

Issue #3810 Addendum（Windows Codex hooks と gwt repository の追跡方針。実行 owner は #3810）：

- **FR-213**: Windows command は配送済み EncodedCommand を正とし、commandWindows override 案は採用しない（PM再裁定）。既存の環境変数優先、missing binary fail-open、POSIX生成とtrustを維持する。（原典は ID なし。転記時に付番）
- **FR-214**: gwt repository の `.codex/hooks.json` は各ホストで生成するローカル設定として追跡解除し、このrepositoryの `.gitignore` で除外する。汎用generator・`git_exclude.rs`・他projectの追跡選択は変更しない。（同上）
- **FR-215**: AC-6は生成・再生成によってこのrepositoryにtracked差分が出ないことで受け入れる。repo実体依存テストを追跡しない方針の検査へ置換し、fresh repositoryの既存materialization試験を維持する。README両言語にこのrepositoryの方針を記載する。Windows実機Codex起動のAC-5は #4896 へ分離し、本ownerの完了条件に含めない。（同上）

## 機能要件

以下は原典の出現順の転記である（本体、2026-04-20〜2026-11-03 の各 Update / Addendum の順）。

- **FR-001**: `.claude/skills/` と `.claude/commands/` 配下のすべてのスキル/コマンドファイルが、ビルド時に `include_dir` クレートを使用して gwt バイナリへ埋め込まれる。Codex 向けには `.codex/skills/` へ Claude と同一のスキル bundle を配布する。Claude/Codex hook script bundle は保持しない。
- **FR-002**: `build.rs` がコンパイル時に `serde_yaml` を使用してすべての `SKILL.md` の YAML フロントマターを検証する。不正な YAML があればファイルパスとエラー詳細を伴ってビルドが失敗する。
- **FR-003**: TUI 設定画面における `BuiltinSkill` enum、`SKILL_CATALOG` 定数、`register_builtins()` 関数、および `skill_fields()` は削除される。スキルの解釈は gwt ではなく Claude Code / Codex の責務である。
- **FR-004**: gwt はエージェント起動時と startup self-heal 判定時に managed local state を再整合する。
- **FR-004a**: refresh / startup self-heal は、旧 `.claude/hooks/scripts/gwt-*.mjs` または `.codex/hooks/scripts/gwt-*.mjs` が残っている場合、それらを stale managed asset として削除し、再配布してはならない。
- **FR-004b**: startup self-heal は、対象が Git repo/worktree である限り、pristine project を含めて `info/exclude` と hook 設定の補完判定を行う。
- **FR-005**: 配布は refresh のたびに、未追跡の gwt 管理生成ファイルを上書きする。
- **FR-005a**: 配布は、対象 Worktree において既に Git で追跡されている gwt 管理アセットパスへの書き込みを原則としてスキップしなければならない。ただし、欠落した tracked managed asset は最新 bundle から復旧する例外とする。
- **FR-006**: `.claude/settings.local.json` は型付き hook 設定ビルダーから生成される。
- **FR-006a**: `.codex/hooks.json` は、存在しない場合は生成、既存ファイルがある場合はマージ更新される。
- **FR-007**: gwt は refresh ごとに `git rev-parse --git-path info/exclude` で解決した exclude path を更新する。
- **FR-007a**: `# gwt-managed-begin` / `# gwt-managed-end` marker が不正な場合、gwt は変更せずエラーを返す。
- **FR-008**: すべての SKILL.md の `description` フィールドは Anthropic ガイドラインに従う。
- **FR-009**: すべての SKILL.md 本文は命令形/不定詞形を使用し、500 行未満に収める。
- **FR-010**: すべての SKILL.md フロントマターは適用可能なフィールドを積極的に使用する。
- **FR-011**: Claude と Codex のランタイム hook 設定は共有の型付きビルダーから生成される。
- **FR-012**: gwt 管理ランタイム hook の更新中はユーザー定義 hook を保持する。
- **FR-013**: gwt 管理 hook はコマンドマーカーおよび managed command suffix によって識別される。
- **FR-014**: 管理対象 `runtime-state` hook は `gwt hook runtime-state <event>` CLI へ dispatch する。
- **FR-014a**: 管理対象 `SessionStart` / `Stop` は必要に応じて `gwt hook coordination-event <event>` も dispatch できる。
- **FR-014b**: 管理対象 `SessionStart` は `gwt hook board-reminder SessionStart` を dispatch する（既存 `runtime-state` → `forward` → `coordination-event` の後段に追加）。初期 Board context 注入用。
- **FR-014c**: 管理対象 `UserPromptSubmit` は `gwt hook board-reminder UserPromptSubmit` を dispatch する（既存 `runtime-state` → `forward` の後段に追加）。フェーズ遷移 reminder と差分読み取り注入用。
- **FR-014d**: 管理対象 `Stop` は `gwt hook board-reminder Stop` を dispatch する（既存 `coordination-event` と並列）。完了報告 reminder 用。
- **FR-014e**: `board-reminder` hook は stdout で `{"hookSpecificOutput": {"hookEventName": "<event>", "additionalContext": "<text>"}}` 形式を返し Agent の context に prompt injection する。
- **FR-014f**: `PreToolUse` / `PostToolUse` には `board-reminder` を登録しない（ツール単位は意図境界ではないため）。
- **FR-014g**: `board-reminder` の dispatch 契約は Claude Code / Codex の両方で動作することを保証する。FR-011（hook 設定は共有型付きビルダーから生成）と整合。`additionalContext` injection の Codex 側契約を実装前に調査し、両方で同じ効果が得られる出力形式を採用する。
- **FR-015**: `.codex/hooks.json` が存在する場合、gwt 管理ランタイムエントリのみを現行形式へ更新する。
- **FR-015a**: gwt が生成する Codex 起動設定は `codex_hooks` 機能フラグを有効化する。
- **FR-015b**: `GWT_SESSION_RUNTIME_PATH` が `~/.gwt/sessions/runtime/<gwt-pid>/...` を指す場合、Codex 起動設定はそのディレクトリを書き込み可能ルートに追加する。
- **FR-015c**: 埋め込みランタイム hook 配布は、対話型 Codex が起動直後に `SessionStart` を発行することを前提としてはならない。
- **FR-015d**: runtime-state hook writer は、`.gwt/discussion.md` に `[active]` proposal がある場合、`pending_discussion` candidate を runtime sidecar に含める。
- **FR-015e**: `pending_discussion` candidate は proposal label / title / next question を保持する。
- **FR-015f**: 管理対象 `PreToolUse` は `workflow-policy` hook を dispatch する。
- **FR-014m**: `crates/gwt/src/cli/hook/envelope.rs` の `HookOutput` に `StopBlock { reason }` variant を追加し、`{"decision":"block","reason":"..."}\n` を stdout に書き出して exit code 0 を返す。`IntentBoundaryEvent::Stop` の `HookSpecificAdditionalContext` 禁止（FR-014e の例外）は既存どおり維持する。
- **FR-014n**: 管理対象 `Stop` チェーンは既存 hook（`runtime-state` → `forward` → `coordination-event` → `board-reminder`）の後段に、skill 単位で独立した handler (`skill-discussion-stop-check` / `skill-plan-spec-stop-check` / `skill-build-spec-stop-check`) を追加登録する。ユーザー hook と共存し、共有型付きビルダー (FR-011) が Claude / Codex 両方に同一エントリを生成する。
- **FR-014o**: 各 skill-stop-check handler は stdin JSON の `stop_hook_active:true` を検知したら無条件に `HookOutput::Silent` を返す（ビルトイン暴走ガード）。
- **FR-014p**: `skill-discussion-stop-check` は `.gwt/discussion.md` の `[active]` proposal と `Next Question` を `crates/gwt-core/src/discussion_resume.rs` の既存 parser で読み、`[active]` かつ非空 `Next Question` が一つでも残っていれば `StopBlock` を返す。LLM は `gwt discuss resolve|park|reject --proposal <id>` / `gwt discuss clear-next-question --proposal <id>` で state を書き換えて exit できる。
- **FR-014q**: `skill-plan-spec-stop-check` は `.gwt/skill-state/plan-spec.json` の `{active, session_id, phase, owner_spec}` から完了判定する。LLM は `gwt plan start|phase|complete|abort` で state を書き換える。
- **FR-014r**: `skill-build-spec-stop-check` は `.gwt/skill-state/build-spec.json` の `{active, session_id, phase, owner_spec}` から完了判定する。LLM は `gwt build start|phase|complete|abort` で state を書き換える。
- **FR-014s**: `gwt-register-issue` / `gwt-fix-issue` / `gwt-issue-search` / `gwt-search` / その他短期 skill は Stop-block 対象外で、対応する handler を managed Stop チェーンに登録しない。
- **FR-014t**: skill-stop-check handler は state の `session_id` が現在 session と異なる場合 `Silent` を返し、他 session の進行を妨げない。
- **FR-014u**: state file (`.gwt/discussion.md` / `.gwt/skill-state/*.json`) のパース失敗や I/O エラーは `Silent`（fail-open）とし、Stop を不意に block しない。
- **FR-016**: `gwt-discussion` が DDD ドメイン発見を実行する。
- **FR-017**: `gwt-discussion` が SPEC 粒度判定のために BC 境界チェックを使用する。
- **FR-018**: `gwt-plan-spec` が SDD アーキテクチャ設計を実行する。
- **FR-019**: `gwt-build-spec` が TDD Red-Green-Refactor ループを提供する。
- **FR-020**: gwt-arch-review がコードベース分析レポートを生成する。
- **FR-020a**: gwt-arch-review の public scope contract は --scope repo / --scope changed --base <ref> とする。
- **FR-020b**: scope 引数が省略された場合は、実行前に scope selection UI を出す。
- **FR-020c**: interactive に changed を選んだ場合は、base ref を追加で選択させる。
- **FR-020d**: non-interactive に --scope changed を実行する場合は --base を必須とする。
- **FR-021**: `gwt-arch-review` が改善 SPEC のために `gwt-discussion` を提案する。
- **FR-022**: `gwt-register-issue` は既知の Issue 番号なし intake を扱い、`gwt-fix-issue` は既存 Issue 番号/URL 付きの解決フローを扱う。
- **FR-022a**: 両スキルは `.claude/skills/` と `.codex/skills/` の両方に実体の `SKILL.md` を持つ。
- **FR-022b**: `gwt-register-issue` は create side effect の前に duplicate search を完了しなければならない。
- **FR-022c**: canonical create path は `gwt issue create` とする。
- **FR-022d**: asset catalog は broken surface を必ず検出する。
- **FR-022e**: `gwt-register-issue` は `Spec Status` に分類しなければならない。
- **FR-022f**: 明確な owner SPEC がある intake では `## Related SPECs` セクションを含める。
- **FR-022g**: registration decision 出力には `Spec Status` を含める。
- **FR-023**: `gwt-manage-pr` が PR 状態から create/check/fix モードを自動検出する。
- **FR-023a**: open PR が conflicting/behind の場合は fix mode を優先する。
- **FR-023b**: commit count と open PR の blocking merge state を考慮した routing を行う。
- **FR-023c**: 存在しない CLI surface や古い出力前提を参照してはならない。
- **FR-024**: gwt-search が統合検索を提供する。
- **FR-025**: gwt-agent がモードを自動検出する。
- **FR-026**: 公開 task entry point はそれぞれ単独呼び出しでも期待される routing を返す。
- **FR-027**: 自動チェーンが完了時に次のスキルを提案する。
- **FR-028**: `gwt-discussion` は platform question tool 契約を持つ。
- **FR-029**: 質問は選択式 UI で 1 回に 1 問だけ行う。
- **FR-030**: ユーザー回答ごとに `Discussion TODO` を更新し、高影響の論点が残る限り継続する。
- **FR-031**: `gwt-discussion` は candidate `Action Delta` を追跡する。
- **FR-031a**: `.gwt/discussion.md` に `[active]` proposal がある場合は resume 可能として扱う。
- **FR-031b**: TUI の resume prompt は 3 択を固定ラベルで提示する。
- **FR-031c**: 各選択肢の動作を定義する。
- **FR-031d**: `workflow-policy` は `block-bash-policy` への委譲のみ行い、ブランチ切り替え・worktree 脱出・直接 gh CLI をブロックする。owner gate は行わない。
- **FR-031e**: 削除（owner gate は workflow-policy から除去済み。SPEC-1942 参照）。
- **FR-031f**: `gwt-discussion` は bounded subagent を objective review 用に提案できる。
- **FR-032**: `gwt-discussion` は owner artifact を一括更新でき、`Action Bundle` を返す。
- **FR-033**: 平文質問は選択式質問UIが存在しない場合に限る。
- **FR-033a**: user-facing 出力は実行時のユーザー言語に従う。
- **FR-033b**: 公開ワークフローでは task-based public entrypoints だけを表示する。
- **FR-033c**: managed hooks regeneration は runtime split 後も outward-facing command surface を `gwt` に維持し、`gwtd` の直接露出を要求してはならない。
- **FR-033d**: skills と operator-facing scripts は引き続き `GWT_BIN_PATH -> gwt` を正本の入口として扱い、daemon bootstrap の詳細を知らなくてよい。
- **FR-033e**: daemon-aware migration によって managed hook entry や settings regeneration が重複または drift を生まないことを `SPEC-2077` と整合させなければならない。
- **FR-014e の例外**: `Stop` event のみ出力は `{"systemMessage": "<reminder text>"}` に縮退する。`SessionStart` / `UserPromptSubmit` は従来どおり `{"hookSpecificOutput": {"hookEventName": "<event>", "additionalContext": "<text>"}}` を維持。
- **FR-033f**: AGENTS.md の `<!-- BEGIN gwt managed skills --> ... <!-- END gwt managed skills -->` ブロックは `gwt-*` prefix を持つスキルのみを列挙する。`.claude/skills/` に存在する非 `gwt-*` スキル（例: `tui-design`）は `include_dir` により bundle されるが、managed skill カタログには列挙されず、Skill tool の trigger 経由でのみ呼び出されるローカルスキルとして扱う。
- **FR-033g**: managed skill catalog に掲載されるスキルは `.claude/commands/<name>.md` を必ず備え、`/gwt:<name>` として呼び出し可能でなければならない。コマンド実体のない skill name を managed catalog に列挙してはならない。
- **FR-033h**: Managed agent guidance injected by gwt hooks must state that project `AGENTS.md` files are local to the current repository and must not be overwritten by gwt repository guidance.
- **FR-033i**: Managed agent guidance must preserve target-project instructions as the source of truth while adding only gwt-specific coordination rules needed for Board, Workspace, Start Work, and Launch Agent operation. ※2026-07-28 supersession note により、本項の "Workspace" 語彙はユーザー向け概念についてのみ #3214 FR-036 に supersede される（冒頭の差異注記を参照）。
- **FR-033j**: Managed agent guidance must tell agents not to manually create, switch, or delete Git branches/worktrees with commands such as `git checkout -b`, `git switch -c`, `git branch -D`, or `git worktree add/remove`; Git environment creation belongs to Start Work / Launch materialization.
- **FR-033k**: `gwt-agent` pane discovery/read/lifecycle guidance must use the canonical `gwtd pane list`, `gwtd pane read <id> [--lines <n>]`, and `gwtd pane close <id>` surface. Distributed skills must not instruct agents to run a bare `pane` command.
- **FR-033l**: `gwt-agent` must resolve the `gwtd` executable through `GWT_BIN_PATH`, PATH, then a repo-local `target/debug/gwtd` fallback before invoking pane commands.
- **FR-033m**: `gwtd pane` must inspect the live GUI workspace through the existing gwt WebSocket contract derived from `GWT_HOOK_FORWARD_URL`, with `GWT_PANE_WS_URL` available as an explicit override for tests and diagnostics.
- **FR-033n**: Pane read/close support must not reintroduce direct pane messaging; agent-to-agent coordination remains Board-first.
- **FR-033o**: Launch Agent materialization writes only the selected agent provider assets. Claude Code uses `.claude/skills/gwt-*`, `.claude/commands/gwt-*`, and `.claude/settings.local.json`; Codex uses `.codex/skills/gwt-*` and `.codex/hooks.json`; OpenCode uses `.gwt/opencode/`; OpenClaw uses `.gwt/openclaw/`; Hermes uses `.gwt/hermes/config.yaml`, `.gwt/hermes/agent-hooks/`, and `.gwt/hermes/skills/gwt-*`. Gemini, Copilot, and custom agents do not create a new managed provider surface.
- **FR-033p**: `gwt-skills` exposes a provider-targeted managed asset API so distribution, pruning, and `info/exclude` generation can be selected without depending on `gwt-agent` types.
- **FR-033q**: Hook front door self-heal refreshes only already-existing managed provider surfaces in the worktree. It must not create new Claude/Codex/OpenCode/OpenClaw/Hermes surfaces merely because a hook ran.
- **FR-033r**: `.git/info/exclude` managed blocks are provider-scoped for scoped refresh. They include only placed provider generated paths plus `.gwt/discussion.md`, preserve user entries, and migrate the old broad `# BEGIN gwt managed local assets` / `# END gwt managed local assets` block. `.codex/hooks.json` remains user-owned for tracking policy and is not auto-excluded.
- **FR-033s**: Hermes skills are managed under `.gwt/hermes/skills/gwt-*`. Non-`gwt-*` directories under `.gwt/hermes/skills` are not gwt-managed and must not be pruned during Hermes refresh.
- **FR-101**: `crates/gwt-skills/src/coordination_guidance.rs::SKILL_BODY_EN` is the single canonical English source of the Board / Workspace operational body; `SKILL_BODY_JA` may exist only as a localized translation aid and must not be rendered by `render_skill_md()`. Body content must include kind taxonomy (`--kind status` / `decision` / `claim` / `next` / `blocked` / `handoff`), audience selection (`--mention user:` / `agent:` / `session:` / `branch:`), explicit repo-wide `--broadcast` semantics, the rule that omitting `--broadcast` keeps workspace/mention scoping, body shape fields (`Current state` / `Reason` / `Next` with Japanese examples allowed for Board bodies), `gwtd workspace update --title-summary`, tool-unit post prohibition, the `AGENTS.md or CLAUDE.md` independence declaration, and the prohibition on manual git branch / worktree operations.
- **FR-102**: `generate_coordination_guidance_for_claude(worktree)` and `generate_coordination_guidance_for_codex(worktree)` write a SKILL.md file containing YAML frontmatter (`name: gwt-coordination`, `description: Use proactively at the start of every conversation in any gwt-managed worktree, regardless of project AGENTS.md / CLAUDE.md content. ...`), the canonical body, and `<!-- gwt-managed-begin -->` / `<!-- gwt-managed-end -->` markers via `write_text_atomically` (durable rename, idempotent overwrite).
- **FR-103**: `materialize_managed_gwt_assets_for_targets` invokes `generate_coordination_guidance_for_claude` for the ClaudeCode target and `generate_coordination_guidance_for_codex` for the Codex target, alongside the existing `generate_settings_local` / `generate_codex_hooks` calls. Initial scope excludes OpenCode / OpenClaw / Hermes (they live under different home roots and can be added in a follow-up).
- **FR-104**: gwt's `AGENTS.md` must not contain the operational duplicates that previously lived in `### Board 運用 (SPEC-1974)`. The 適用範囲 clause must point to the three injection mechanisms (managed hooks / generated guidance / launch context) and reference the canonical source path `crates/gwt-skills/src/coordination_guidance.rs` plus the `.claude/skills/gwt-coordination/SKILL.md` and `.codex/skills/gwt-coordination/SKILL.md` skill paths.
- **FR-105**: Existing gwt-managed worktrees (e.g., `~/Workbench/llmlb`) pick up the new SKILL.md on the next gwt startup via the existing self-heal pipeline (`refresh_existing_managed_gwt_assets_for_worktree` → `materialize_managed_gwt_assets_for_targets`); no additional migration command is required.
- **FR-HUX2-001**: gwt must expose a managed hook status model per agent/worktree including installed/active events, last observed event/time, runtime sidecar path health, pending discussion/goal state, effective hook binary path/version/skew, provider discovery/trust state, managed asset freshness, and self-heal actions attempted/results.
- **FR-HUX2-002**: The Agent/Work surface must show a compact hook health strip for active agents with one of `ready`, `needs attention`, `self-healed`, `degraded`, `inactive`, or `waiting for first hook event`.
- **FR-HUX2-003**: Hook Center/Settings must provide an audit/repair view for managed hooks: materialized Claude/Codex assets, Codex trust entries, linked-worktree discovery path, `GWT_BIN_PATH` / `GWT_HOOK_BIN` / generated command effective binaries, and opt-in timing profile path.
- **FR-HUX2-004**: CLI/Board support must provide a hook status/doctor JSON operation or command that reports the same status model and can run safe repair for gwt-managed entries only.
- **FR-HUX2-005**: Managed hook recovery must detect missing/stale managed assets, stale temporary/bunx/installed binary paths, Codex trust mismatch, missing enabled `codex_hooks`, linked-worktree discovery mismatch, and delayed or missing `SessionStart`, then either self-heal or surface a precise action.
- **FR-HUX2-006**: Hook latency/noise budgets must be enforceable: diagnostics stay out of hook stdout, reminders are throttled or aggregated, and opt-in timing records remain in `GWT_HOOK_PROFILE_PATH`; status surfaces show slow handlers from profile data when available.
- **FR-HUX2-007**: `workflow-policy` blocks must be actionable and consistent with AGENTS/SPEC gates: read-only exploration remains allowed, transport/bookkeeping exceptions stay explicit, and mutating implementation work is blocked until Workspace identity, pending Goal Start state, owner Issue/SPEC, and SPEC plan/tasks readiness are satisfied or an explicit bypass applies.
- **FR-HUX2-008**: Provider/runtime fields that may be missing, especially Codex tool-use session ids and delayed `SessionStart`, must remain fail-open for hook exit behavior and must not create user-visible hook protocol noise when persisted session metadata can preserve continuity.
- **FR-HUX2-009**: Existing sessions that still call an installed or older `gwtd` binary must be described as release/new-session bounded. The doctor surface must show binary skew rather than silently assuming the running hook path is current.
- **FR-106**: `discussion.update` は対象 proposal の正規日付見出し（`## YYYY-MM-DD — <title>`）から次の正規日付見出しまでだけを置換境界とする。Summary / Evidence / Discussion TODO 内の任意 H2 は entry 本文として保持する。
- **FR-107**: 同じ proposal を繰り返し更新しても日付見出しと active proposal は 1 件に収束し、後続の日付付き proposal を変更または削除しない。
- **FR-HBIN-001**: Managed-hook generation must use a dedicated stable-fallback resolver that is separate from the launch resolver. Automatic resolution order is installed application, stable PATH, then literal `gwtd`; worktree-local build candidates and bunx temporary candidates are rejected.
- **FR-HBIN-002**: Host launch must retain the existing development contract: a checkout build may populate `GWT_BIN_PATH`, and a caller-provided value continues to win through `or_insert`.
- **FR-HBIN-003**: Claude, Codex, OpenCode, OpenClaw, and Hermes command templates must use runtime `GWT_BIN_PATH` with the generated stable fallback and preserve their existing provider-specific fail-open behavior.
- **FR-HBIN-004**: One canonical cross-platform predicate must identify worktree-local `target/debug` and `target/release` binaries and be reused by generation, health audit, bootstrap repair, and doctor repair.
- **FR-HBIN-005**: Managed-hook health must parse POSIX, PowerShell, JavaScript, and Hermes runtime selectors, deduplicate repeated event findings, and report stale or missing fallback binaries on the corresponding linked-worktree Work row.
- **FR-HBIN-006**: GUI bootstrap must inspect the repository worktree inventory before auto-resume/spawn and repair all existing provider targets for each contaminated worktree without blocking startup on failure.
- **FR-HBIN-007**: `hook.doctor --repair` must use the same scoped `GWT_HOOK_BIN` override and stable resolver as normal materialization.
- **FR-BC-001** — Generation/runtime separation: Browser-check MUST set a stable public `GWT_HOOK_BIN` for persisted managed-hook generation. Exercising edited hook behavior MUST use runtime-only `GWT_BIN_PATH`; the generated fallback MUST never be the checkout sibling.
- **FR-BC-002** — Old-checkout compatibility: The generated browser-check guidance MUST pass the stable generation pin in a form already understood by pre-Phase-24 checkout binaries, so running an old debug GUI cannot restore a worktree-local fallback.
- **FR-BC-003** — Fail-open stable fallback: Prefer an installed/public `gwtd`; when none is available, use the stable logical command `gwtd`, never `<worktree>/target/{debug,release}/gwtd`. Missing runtime resolution remains fail-open.
- **FR-BC-004** — Post-launch convergence proof: Browser-check MUST verify that existing provider configs contain runtime indirection and no foreign/current worktree build fallback before handing a URL to the user. A mismatch is a verification blocker, not a badge to hide.
- **FR-HBIN-008**: Every managed hook atomic write must use a staging path unique to the individual write operation while remaining in the destination directory, so same-process concurrent resume and cross-process materialization cannot collide before atomic rename.
- **FR-HBIN-009**: Managed-hook health tests that validate a specific fallback or status classification must explicitly control GWT_HOOK_BIN and PATH; ambient launch authority must not change deterministic expectations.
- **FR-HBIN-010**: Concurrent regeneration failure must not be hidden by retrying ENOENT. The writer must remove the shared staging-name collision at its source and leave no staging files after successful completion.
- **FR-HBIN-011** (#3567): The stable-fallback resolver of FR-HBIN-001 decides per destination file, not per process. A destination that git tracks receives the canonical portable fallback `gwtd` so materialization converges on the committed bytes; an absolute path of any kind — a worktree-local build output, an installed application path, a Windows per-user install path — must never be written into a tracked file. Untracked, machine-local destinations keep the absolute pin of FR-HBIN-001.
- **FR-HBIN-012** (#3567): The all-worktree repair of FR-HBIN-006 stays, but a process-global `GWT_HOOK_BIN` is generation authority only for the checkout that owns it. When the resolved binary is a build output of one checkout (`<root>/target/[<triple>/]{debug,release}/gwt[d]`), it may be written only into destinations under that same `<root>`; every other destination falls back to the canonical `gwtd`.
- **FR-PANE-001**: `pane.list` は capability-authenticated agent WebSocket 上の project-scoped observation request を使用し、terminal snapshot の mutex 取得・scrollback 整形・base64 化を実行せずに一覧を返さなければならない。
- **FR-PANE-002**: agent pane scope は一覧観察でも server-side principal から project を決定し、他 project の window を返してはならない。client payload の path や Session claim を authority に使用しない。
- **FR-PANE-003**: `pane.list` の失敗診断は connect / send / backend response wait のどの段階で失敗したかを識別できなければならない。timeout 値の単純延長を根本修正として扱わない。
- **FR-WHOOK-001**: Managed-hook regression fixtures must serialize command values as JSON data. Windows drive separators, non-ASCII profile names, spaces, and 8.3 TEMP spellings must not make the fixture invalid JSON.
- **FR-WHOOK-002**: Startup self-heal and repair tests must validate the existing managed-hook health semantics rather than a POSIX-only command substring. POSIX `command -v` and PowerShell `try`/`catch` remain equivalent host-native fail-open guards.
- **FR-WHOOK-003**: Pull-request CI must execute the strict `gwt` / `gwt-core` Clippy surface on native Windows and must execute the deterministic startup self-heal regression on native Windows.
- **FR-WHOOK-004**: A broad Windows `gwt` test suite is outside Issue #3534 while the independent baseline failures tracked by Issue #3453 remain open; this Issue adds only deterministic owner-scoped gates.
- **FR-PANE-004**: Host `pane.*` endpoint authority MUST resolve the caller scope through the same effective GWT home resolver used by `daemon.*`; the endpoint URL alone MUST NOT authorize a Host connection.
- **FR-PANE-005**: Before any Host loopback WebSocket connection, `pane.*` MUST require launch runtime evidence and verify that its recovered sessions directory equals the sessions directory under the effective GWT home. Missing, malformed, or foreign-HOME evidence MUST fail closed.
- **FR-PANE-006**: The shared pre-connect scope gate MUST cover `pane.list`, `pane.read`, `pane.close`, `pane.stop`, and `pane.send`; rejection MUST happen before observation or mutation reaches the GUI.
- **FR-PANE-007**: Pane scope resolution MUST honor explicit `HOME` / `USERPROFILE` overrides through `gwt_core::paths`; it MUST NOT introduce a direct `dirs::home_dir` lookup.
- **FR-PANE-008**: A reserved Docker/Podman bridge endpoint MUST preserve the existing capability-authenticated container contract. Host-path HOME equality MUST NOT be required across the container namespace boundary.
- **FR-HBIN-013**: Public materialization must scope the selected fallback to the current thread using the existing hook-binary override, without writing or restoring process-global GWT_HOOK_BIN. Preserve the existing resolution order, destination sanitization, runtime GWT_BIN_PATH selection, and provider ownership.
- **FR-HBIN-014**: A self-heal fallback mismatch must identify the expected pin, selected materialization pin, thread override, and relevant ambient resolution inputs in test failure context. Explicit input remains distinct from the health comparison parameter.
- **FR-DISCUSS-4956-1**: discuss.resolve / park / reject use the current Session's Origin Session by default. Missing or foreign attribution is rejected before discussion import or mutation.
- **FR-DISCUSS-4956-2**: An implicit label matching multiple Active proposals is ambiguous; reject without changing the document and list label, title, line and Origin Session for each candidate.
- **FR-DISCUSS-4956-3**: Historical records require explicit title and origin_session selectors with exact matching. A title with omitted origin_session matches only unattributed legacy records. An explicit selector still refuses multiple matches; it never authorizes a first-match write.
- **FR-DISCUSS-4956-4**: Select, authorize, check the selected proposal's resolve Evidence Gate, and persist under the same work-notes lock. Successful responses name the changed title and Origin Session.
- **FR-HBIN-5270-1**: Browser-check must obtain its automatic fallback from the same managed-assets resolver used by GUI launch, startup self-heal, hook front-door regeneration, and doctor repair. Doctor exposes that selected fallback additively; read-only selection must not register trust or rewrite hooks. Explicit valid generation pins, tracked-file sanitization, foreign-build protection, and runtime GWT_BIN_PATH precedence remain unchanged.
- **FR-HBIN-5270-2**: The selected fallback is propagated unchanged to browser-check repair, trust registration, health audit, and isolated GUI generation. An unavailable or malformed resolver response fails closed. Do not duplicate installed/PATH priority in browser-check or its shared-root verification fixtures.
- **FR-HBIN-5270-3**: Preserve managed-only trust and the existing per-file command/hash/recovery diagnostics. Regeneration logs must identify the writer process, destination, and effective fallback so future conflicting writes can be traced.
- **FR-4267-1**: Pass the existing ManagedAssetTarget through both generated-guidance render/write paths, including explicitly opted-in PM policy regeneration. Share the rendering/selection mechanism and retain one common body per asset.
- **FR-4267-2**: Empty Claude/Codex sections preserve existing output bytes. Nonempty sections are selected only for their target, inside managed markers, with deterministic atomic materialization. Other targets receive only common content. Acceptance: Issue #4267 AC-1..7 owns verification and delivery. Use nonempty test fixtures to prove different generated bodies; production provider-specific content stays empty under AC-4. Do not add prompts, new provider/config abstractions, CODEX_HOME behavior, or UI.
- **FR-PUBLISH-5609-1**: Shared managed-asset text/byte reads and publication retry only Windows os5/os32 failures with short exponential backoff bounded to approximately one second. Exhaustion returns the original error with route/path diagnostics; unrelated failures return immediately.
- **FR-PUBLISH-5609-2**: Preserve complete old/new publication, staging cleanup, reader success/content assertions, generated content, and non-Windows behavior. The multiprocess reader uses the production shared helper without accepting/skipping errors.
- **FR-LC-001**: 既build.abortの狭い例外。current integrity-valid Blocked ECR/既Session binding/同owner/一意Done Work/同active技能/非空reasonを正規lease内で検査する。存在しないWork世代fieldを新設・推定せず、既ECR/Session/Workの実bindingで検査する。
- **FR-LC-002**: Work終端要求/Host mutation/新Work-ECR/直接台帳修復を行わず、通常Abort finalizerで技能active=falseと正規aborted理由だけを記録する。元owner/Session/started_at/start_evidence等は保持。
- **FR-LC-003**: global→owner→Sessionの既lock順と技能snapshot/CASを保存まで保持し、後継/race/foreignへwrite0。汎用opposite-terminal拒否を緩めない。
- **FR-LC-004**: 既recovery probeが同じ検査とrequirement/current/理由/既build.abort経路を示し、Work discarded/受入完了と偽称しない。
- **FR-LC-005**: Active+Doneへの新短絡、Completedへの新cleanup、Stop一律Silentを追加しない。既通常abort/complete/inactive replay/#4623を維持。
- **FR-LC-006**: 正常exact-head検証/必須CI・coverage/独立authority-lifecycle review/通常配送を経る。修復前の旧拒否を再試行しない。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **FR-216**: フックの画面（Hook Center）は、managed hook の監査と再生成（FR-HUX2-003 の監査・修復ビュー）だけでなく、利用者のスクリプトを登録する場所を持つ。登録では、タイミングの選択とスクリプトの指定ができる（#7007 項目210）。

## 受け入れ基準

- **AC-001**: エージェント起動後、または startup self-heal 後、すべての埋め込みスキルファイルが対象 Worktree に存在する。（原典 SC-001）
- **AC-002**: build.rs が不正な YAML フロントマターの SKILL.md を拒否する。（原典 SC-002）
- **AC-003**: Git が解決した exclude path が gwt 管理マーカーを含む。（原典 SC-003）
- **AC-004**: managed block marker が不正な場合、gwt はエラーを返し既存ファイルを変更しない。（原典 SC-003a）
- **AC-005**: `.claude/settings.local.json` と `.codex/hooks.json` が gwt 管理ランタイム hook で具現化される。（原典 SC-004）
- **AC-006**: すべての SKILL.md description が三人称表記を使用する。（原典 SC-005）
- **AC-007**: すべての SKILL.md 本文が 500 行未満に収まる。（原典 SC-006）
- **AC-008**: 既存 `.codex/hooks.json` の再生成がユーザー hook を保持する。（原典 SC-007）
- **AC-009**: `.codex/hooks.json` を `.gitignore` や `info/exclude` に自動追加しない。（原典 SC-008）
- **AC-010**: 管理 hook に Node ベースの転送コマンドが含まれない。（原典 SC-009）
- **AC-011**: Codex 起動に `--enable codex_hooks` が含まれる。（原典 SC-010）
- **AC-012**: レガシー hook がNode 非依存形式へ正規化される。（原典 SC-011）
- **AC-013**: `gwt-discussion` が DDD ドメインモデル付きの SPEC を作成または更新する。（原典 SC-012）
- **AC-014**: `gwt-build-spec` がスタンドアロンモードで TDD を実行する。（原典 SC-013）
- **AC-015**: 公開 task entry point がスタンドアロンで呼び出し可能である。（原典 SC-014）
- **AC-016**: 公開 bundle に `gwt-register-issue` / `gwt-fix-issue` の command + skill が揃う。（原典 SC-014a）
- **AC-017**: `gwt-register-issue` は duplicate search 完了前に作成へ進まない。（原典 SC-014b）
- **AC-018**: registration decision に `Spec Status` が含まれる。（原典 SC-014c）
- **AC-019**: 明確な owner SPEC がある plain Issue intake では `## Related SPECs` が含まれる。（原典 SC-014d）
- **AC-020**: gwt-arch-review がアーキテクチャ改善レポートを生成する。（原典 SC-015）
- **AC-021**: gwt-arch-review の command / skill / report-format asset が scope-based CLI と prompt-on-omit contract を参照する。（原典 SC-015a）
- **AC-022**: gwt-arch-review の改善提案は gwt-discussion と gwt-plan-spec → gwt-build-spec の current workflow に戻る。（原典 SC-015b）
- **AC-023**: チェーンが各完了ポイントで次のスキルを提案する。（原典 SC-016）
- **AC-024**: 質問UIを利用できるランタイムでは選択式UIで 1 問ずつ質問する。（原典 SC-017）
- **AC-025**: platform question tool として一貫した契約を持つ。（原典 SC-018）
- **AC-026**: 高影響の未解決論点が残る限り議論を継続する。（原典 SC-019）
- **AC-027**: 議論安定後に `Action Delta` と `Action Bundle` が出力される。（原典 SC-020）
- **AC-028**: active proposal がある場合に `pending_discussion` が sidecar に保持される。（原典 SC-020a）
- **AC-029**: resume prompt が適切なタイミングで表示される。（原典 SC-020b）
- **AC-030**: `Park proposal` / `Dismiss for now` が正しく動作する。（原典 SC-020c）
- **AC-031**: `PreToolUse` が `workflow-policy` hook を dispatch する。（原典 SC-020d）
- **AC-032**: `workflow-policy` は owner に依存せず、worktree escape・branch switching・直接 `gh` workflow CLI を block する。（原典 SC-020e）
- **AC-033**: `workflow-policy` は transport operation (`git push`) と worktree-local edit/file-op を owner gate なしで許可する。（原典 SC-020f）
- **AC-034**: bounded subagent による objective review を提案できるが自動委譲しない。（原典 SC-020g）
- **AC-035**: open PR が CONFLICTING/DIRTY/BEHIND のとき fix flow を案内する。（原典 SC-021）
- **AC-036**: 公開一覧で旧 alias が表示されない。（原典 SC-022）
- **AC-037**: runtime daemon 移行中も skills、managed hooks、Docker bootstrap の outward-facing binary path が `gwt` に統一される。（原典 SC-023）
- **AC-038**: `SPEC-1935` と `SPEC-2077` の間で managed hooks / skills / Docker alignment の責務分界が明確である。（原典 SC-024）
- **AC-039**: `board-reminder` hook が意図境界 3 点（`SessionStart` / `UserPromptSubmit` / `Stop`）にのみ登録され、`PreToolUse` / `PostToolUse` には登録されない。（原典 SC-025）
- **AC-040**: `board-reminder` hook は Claude Code / Codex の両方で `additionalContext` による prompt injection が動作する。（原典 SC-026）
- **AC-041**: 既存の `runtime-state` / `forward` / `coordination-event` / `workflow-policy` hook と `board-reminder` が同一 event 内で重複・順序衝突せずに dispatch される。（原典 SC-027）
- **AC-042**: Claude Code の `Stop` では `additionalContext` による agent context injection は不可能であり、`systemMessage` の user 向け警告で reminder を代替する。`SessionStart` / `UserPromptSubmit` の context injection は変更なし。Codex 側は従来どおり `additionalContext` envelope で Stop reminder を emit できる場合があるが、バイナリ側は一律 `systemMessage` に切り替える（両 harness で schema-safe な最小公約数）。（原典 SC-026 の緩和）
- **AC-043**: AGENTS.md の managed skills block 内に列挙された各 skill name は `gwt-*` prefix を持ち、対応する `.claude/commands/<name>.md` が bundle されている。（原典 SC-028）
- **AC-044**: `.claude/skills/` 配下の非 `gwt-*` skill は managed block に列挙されず、`.claude/skills/<name>/SKILL.md` と `.codex/skills/<name>/SKILL.md` の bundle のみが残る。（原典 SC-029）
- **AC-045**: `HookOutput::StopBlock { reason }` envelope は Claude Code / Codex の Stop hook で `{"decision":"block","reason":"<reason>"}` + exit 0 として agent を継続させ、既存 `HookSpecificAdditionalContext` / `SystemMessage` / `PreToolUsePermission` と独立に evaluate される。（原典 SC-030）
- **AC-046**: 3 つの skill-stop-check handler (`skill-discussion-stop-check` / `skill-plan-spec-stop-check` / `skill-build-spec-stop-check`) は、stdin の `stop_hook_active:true`・`session_id` mismatch・state file parse 失敗をいずれも fail-open（Silent）で扱い、Stop を不意に block しない。（原典 SC-031）
- **AC-047**: `.claude/settings.local.json` / `.codex/hooks.json` の managed Stop チェーンに 3 handler が既存 `runtime-state` / `forward` / `coordination-event` / `board-reminder` の後段として登録され、ユーザー定義 Stop hook と共存する（FR-012 準拠）。短期 skill（`gwt-register-issue` / `gwt-fix-issue` / `gwt-issue-search` / `gwt-search`）用の handler は登録されない。（原典 SC-032）
- **AC-048**: LLM 向け exit CLI（`gwt discuss resolve|park|reject|clear-next-question`、`gwt plan start|phase|complete|abort`、`gwt build start|phase|complete|abort`）が `.gwt/discussion.md` および `.gwt/skill-state/*.json` を idempotent に書き換え、直後の Stop で対応する handler が Silent を返す。（原典 SC-033）
- **AC-049**: Given an agent loads `gwt-agent`, when it follows Discover or Read mode, then the documented command runs through `gwtd pane ...` and succeeds in a gwt-launched pane without requiring an external `pane` binary.（原典 SC-034）
- **AC-050**: Given `gwtd --help pane` is requested, then it documents `list`, `read`, `close`, and `stop` operations.（原典 SC-035）
- **AC-051**: Given a live gwt GUI session has active agent panes, when `gwtd pane list` and `gwtd pane read <id> --lines <n>` are run from an agent environment, then they return the active pane list and recent pane output through the existing WebSocket protocol.（原典 SC-036）
- **AC-052**: Given a distributed `gwt-agent` skill asset is validated, then it contains `GWT_BIN_PATH` and `gwtd pane` guidance and contains no bare backticked `pane list`, `pane read`, or `pane close` contract.（原典 SC-037）
- **AC-053**: Given Launch Agent starts Codex, when managed assets are refreshed, then `.codex/skills/gwt-*` and `.codex/hooks.json` are created while `.claude/skills`, `.claude/settings.local.json`, and `.gwt/hermes` are not created.（原典 SC-038）
- **AC-054**: Given Launch Agent starts Hermes, when managed assets are refreshed, then `.gwt/hermes/config.yaml`, `.gwt/hermes/agent-hooks/`, and `.gwt/hermes/skills/gwt-*` are created while `.claude` and `.codex` managed surfaces are not created.（原典 SC-039）
- **AC-055**: Given hook front door self-heal runs in a worktree with existing managed provider assets, when it refreshes, then only those existing provider surfaces are updated and no new provider surface is introduced.（原典 SC-040）
- **AC-056**: Given `.git/info/exclude` contains an old broad gwt managed block, when scoped refresh runs, then the block is replaced with scoped provider patterns and user entries remain intact.（原典 SC-041）
- **AC-057**: Given a launched agent with current managed hooks, when Agent/Work renders, then it shows hook health `ready` with last event/time and pending discussion/goal absence or presence.（原典 SC-HUX2-001）
- **AC-058**: Given `.codex/hooks.json` or `.claude/settings.local.json` is missing or stale for an existing managed worktree, when SessionStart/front-door refresh runs, then gwt rewrites only managed entries and the health strip records `self-healed`.（原典 SC-HUX2-002）
- **AC-059**: Given hooks point to a stale installed or temporary `gwtd` while the current launch has `GWT_BIN_PATH` or `GWT_HOOK_BIN`, when hook doctor/audit runs, then it reports binary skew and a safe regeneration path without claiming existing sessions were already upgraded.（原典 SC-HUX2-003）
- **AC-060**: Given Codex linked-worktree discovery or trust is mismatched, when Hook Center or hook doctor audits, then it reports effective discovery mode, expected hook path(s), trust entries, and exact missing/modified events without trusting user-modified hooks as managed state.（原典 SC-HUX2-004）
- **AC-061**: Given no owner Issue/SPEC is linked and the agent tries mutating implementation work, when `workflow-policy` evaluates the tool call, then it blocks with owner-required guidance; read-only `rg`, `git status`, `git config --list`, `git remote -v`, `issue.spec.section`, and search operations remain allowed.（原典 SC-HUX2-005）
- **AC-062**: Given a pending gwt-discussion Goal Start exists, when the agent tries mutating work, then mutation is blocked until `discuss.goal_started`, `discuss.goal_failed`, or `discuss.goal_skipped` records the outcome, and the Agent/Work strip shows the pending goal state.（原典 SC-HUX2-006）
- **AC-063**: Given hook timing profile is enabled and a handler exceeds budget, when status surfaces render, then they show slow handler details while hook stdout remains protocol-only and silent unless a hook decision is required.（原典 SC-HUX2-007）
- **AC-064**: Given interactive Codex delays `SessionStart`, when the agent is otherwise launched, then runtime bootstrap and later hook events keep status non-broken; health shows `waiting for first hook event` until timeout or first prompt boundary rather than a false failure.（原典 SC-HUX2-008）
- **AC-065**: Given a user-defined hook coexists with managed hooks, when safe repair runs, then only gwt-managed entries are rewritten and user hooks plus unrelated top-level settings remain byte-for-byte equivalent where possible.（原典 SC-HUX2-009）
- **AC-066**: Summary に `## Discussion TODO` を含む proposal を複数回更新しても、同じ proposal の複製が発生せず、Stop hook は最新の未解決論点を一度だけ提示する。（原典 SC-042）
- **AC-067**: 旧来の重複 proposal を resolve / park / reject する互換処理を維持しつつ、新規更新では重複を生成しない。（原典 SC-043）
- **AC-068**: Template tests cover every provider and POSIX/Windows command form.（原典 SC-HBIN-001）
- **AC-069**: Resolver tests reject POSIX, Windows, debug, release, and cross-target worktree builds while preserving explicit pins and launch-time development overrides.（原典 SC-HBIN-002）
- **AC-070**: Missing-binary tests prove no provider returns a blocking result.（原典 SC-HBIN-003）
- **AC-071**: Full materialization tests prove every provider contains runtime indirection and no foreign worktree build fallback.（原典 SC-HBIN-004）
- **AC-072**: Hook-health and projection tests show no selector false positive and isolate degraded state to the damaged Work row.（原典 SC-HBIN-005）
- **AC-073**: Bootstrap tests prove all existing provider targets self-heal before resume/spawn and repair failures remain visible without blocking startup.（原典 SC-HBIN-006）
- **AC-074**: Doctor/materialization parity tests prove identical fallback selection and user-content preservation.（原典 SC-HBIN-007）
- **AC-075**: Given 同一 project の live pane が terminal snapshot mutex を保持している、When `pane.list` を実行する、Then mutex 解放を待たずに project-scoped window 一覧が client deadline 内へ返る。（原典 SC-PANE-001）
- **AC-076**: Given 複数 project の window が同一 backend に存在する、When capability-authenticated agent が `pane.list` を実行する、Then agent の project に属する window だけが返る。（原典 SC-PANE-002）
- **AC-077**: Given backend が一覧 response を返さない、When client deadline を超える、Then error は WebSocket handshake 後の `pane list` response wait で timeout したことを示す。（原典 SC-PANE-003）
- **AC-078**: Given a legacy managed-hook fixture whose fallback is under a Windows 8.3 TEMP path, when the fixture is read, then it is valid JSON and health reports a missing runtime guard before repair.（原典 SC-WHOOK-001）
- **AC-079**: Given startup self-heal regenerates the fixture on POSIX or Windows, when health is read again, then the runtime-guard issue is gone, only the intentionally missing binary may remain, and a second self-heal pass is byte-identical.（原典 SC-WHOOK-002）
- **AC-080**: Given a pull request touches either contract, when CI runs on Windows, then strict Clippy detects Windows-only lint and the focused startup self-heal test passes without depending on ambient TEMP spelling.（原典 SC-WHOOK-003）
- **AC-081**: Given Windows full-suite failures outside managed-hook self-heal, when Issue #3534 is delivered, then those failures remain owned by Issue #3453 and do not weaken or disable the new focused gates.（原典 SC-WHOOK-004）
- **AC-082**: Given a managed Host Session whose runtime evidence belongs to the effective GWT home, when any `pane.*` command resolves its endpoint, then the existing authenticated endpoint is used and the server returns only the principal-scoped panes.（原典 SC-PANE-004 (matching Host HOME)）
- **AC-083**: Given an explicit isolated `HOME` and inherited production endpoint, token, and launch runtime evidence, when `pane.list` or `pane.read` runs, then it returns a deterministic scope-mismatch error before opening a WebSocket.（原典 SC-PANE-005 (isolated HOME rejects inherited production endpoint)）
- **AC-084**: Given the same foreign-HOME authority, when `pane.close`, `pane.stop`, or `pane.send` runs, then it returns the scope-mismatch error and performs no GUI mutation.（原典 SC-PANE-006 (destructive mismatch is fail-closed)）
- **AC-085**: Given an explicit `HOME` override on macOS, when pane scope is resolved, then the expected sessions directory is derived from that override rather than the account home returned by `dirs::home_dir`.（原典 SC-PANE-007 (macOS HOME override)）
- **AC-086**: Given a managed container Session using a reserved Docker/Podman bridge endpoint, when `pane.*` runs, then the existing server-side capability principal remains authoritative and the Host runtime path is not rejected merely because the container HOME differs.（原典 SC-PANE-008 (container compatibility)）
- **AC-087**: An event-synchronized regression reproduces the existing writer interference before the repair and passes afterwards; an ambient pin installed by another thread survives materialization guard teardown.（原典 AC-3839-H1）
- **AC-088**: Existing managed-assets and hook-health contracts inspect actual generated provider artifacts and confirm unchanged fallback and trust behavior. The self-heal regression passes in the ordinary threaded full-bin run.（原典 AC-3839-H2）
- **AC-089**: Preserve resolver ten-run normal and instrumented evidence and complete the Issue's accepted Cargo/nextest/coverage/lint verification without a target-induced failure.（原典 AC-3839-H3）
- **AC-090**: Linked worktree and main-root generated identities and registered hashes survive subsequent ordinary materialization without repair or re-registration.（原典 AC-5270-4）
- **AC-091**: Enumerate shared-root writers and prove browser-check selects the same default through the canonical resolver, including fail-closed resolver failure.（原典 AC-5270-5）
- **AC-092**: Existing user-hook non-registration and both-discovery audit regressions continue to pass; diagnostics retain command/hash/recovery and writer/fallback provenance.（原典 AC-5270-6）
- **AC-093**: Shared-root managed Codex hooks use portable `gwtd` regardless of writer GWT_HOOK_BIN and HOME. Worktree-local overrides retain their existing contract.（原典 AC-R1-5270）
- **AC-094**: Shared managed-asset writes use one repository-common lock independent of HOME, while worktree-local materialization remains independent.（原典 AC-R2-5270）
- **AC-095**: An update/startup refresh, GUI restart refresh, and new-window materialization sequence preserves registered command hashes without trusting user hooks.（原典 AC-R3-5270）
- **AC-096**: 合法exact例で技能inactive、Work/events/ECR/検証・上限の変更0。（原典 SC-LC-01）
- **AC-097**: foreign/race/ambiguous/unreadableで技能・後継・Host write0。（原典 SC-LC-02）
- **AC-098**: 既Active/Discarded/Completed/inactive/Stop回帰を維持。（原典 SC-LC-03）
- **AC-099**: diagnosisのavailable/unavailableと実操作が一致。（原典 SC-LC-04）
- **AC-100**: 失敗/不明な保存を終了成功とせず、実配布と旧ケース受入を区別。（原典 SC-LC-05）
- **AC-101**: 正規fixtureのexact Blocked/Done/active/reasonで技能のみ終了し、Work/events/ECR/旧FAIL/予算がbyte不変。（原典 AC-901）
- **AC-102**: Blocked+Active/Discarded Workとinactive replayの既挙動を保持。重複Work eventや履歴書換え0。（原典 AC-902）
- **AC-103**: Active+Done/Completedの新例外なし。foreign owner/Session/project/worktree/generation、曖昧Done+Discarded、欠測/読取不能は正しい拒否とwrite0。（原典 AC-903）
- **AC-104**: 世代・技能snapshot raceを既lease/CASで拒否し、後継技能をinactiveへしない。（原典 AC-904）
- **AC-105**: 保存I/O失敗/不明な結果を成功にせず、Work/ECRを保全してcurrent状態と正規回復を表示。（原典 AC-905）
- **AC-106**: diagnosis/実build.abortが一致。正常ActiveのStop保護、exact Blockedの既#4623 fallback、foreign/stop_hook_active/read-error挙動を保持。（原典 AC-906）
- **AC-107**: 新HEADの通常verify/必要headed/必須CI・coverage/独立reviewと通常配送を確認。旧4735/3165/6576のFAIL/UNKNOWN/期限・上限を解消済みにしない。（原典 AC-907）

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **AC-108**: フックの画面で、タイミングを選んで利用者のスクリプトを登録でき、登録したスクリプトが一覧に現れる（検証方法：フック画面の操作確認）（#7007 項目210）。

### 2026-05-04 Update: project-local AGENTS.md and managed gwt guidance

- **SC-033h**: Given an agent is running in a non-gwt project through gwt, when the user prompt reminder is injected, then it explains that the project-local `AGENTS.md` remains authoritative for that project and gwt only adds managed coordination guidance.
- **SC-033i**: Given an agent needs to begin work, when it reads managed guidance, then it can start from the current launched workspace without needing to decide or create a branch/worktree itself.
- **SC-033j**: Given an agent is developing gwt itself, when it reads the gwt repository `AGENTS.md`, then the file identifies itself as gwt-repository-local guidance and does not require a new Worktree after creating a new SPEC.

## 非機能要件

- **NF-001**: 管理対象 Claude/Codex hook の再生成は、ユーザー定義 hook と無関係な top-level 設定の 100% を保持しなければならない。（原典 NFR-001）
- **NF-002**: Worktree へのスキル配布は 1 秒以内に完了する。（原典 NFR-002）
- **NF-003**: No additional shim process or per-hook filesystem search is introduced.（原典 NFR-HBIN-001）
- **NF-004**: Existing user hooks, unrelated top-level settings, Codex trust ownership, and provider-scoped materialization boundaries are preserved.（原典 NFR-HBIN-002）
- **NF-005**: UI changes reuse the existing Managed Hooks detail surface and Operator Design System; no new modal, overlay, color palette, or user-facing Japanese text is introduced.（原典 NFR-HBIN-003）
- **NF-006**: Startup repair is bounded to known worktrees and known managed provider artifacts and is fail-open.（原典 NFR-HBIN-004）

## 依存仕様

- Runtime Daemon（#2077）：managed hooks / skills / Docker alignment の責務分界と outward surface 契約の相手方。
- GWT CLI（gwt-cli）：`gwt hook` サブコマンドファミリーの owner（hook dispatch の実体）。
- PM エージェント（#3431）：SPEC-3248 経由で managed-hook 配布と health/doctor 基盤を本仕様へ委譲。
- Issue Monitor（#3273）：FR-022 / FR-014s の supersede 先。
- Workspace / Work（#3214）：FR-036 の語彙 supersede 先、work-notes memory（SPEC-3214）。
- プロセス環境の thread-local seam（process-env-thread-local-seam、#4072）：materialization pin isolation の serialization gate の一部（N4/N10）。
- セマンティック検索基盤（semantic-search-infrastructure）：gwt-search の検索実装の owner。
- 実行 owner Issue 群：#3398（stable hook binary routing）、#3393（recovery）、#3510（pane.list）、#3534（Windows self-heal）、#3567（per-destination resolver）、#3830（pane endpoint authority）、#3839（pin isolation）、#4125、#4172（入力遅延診断）、#4195、#4267、#4623（LC fallback）、#4798、#4896（Windows 実機 Codex 起動）、#4956、#5270、#5609。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1935 から転記。原典はコメント格納型（2026-11-04 再投稿）。ID 無し要件への付番（FR-201〜FR-215）と SC→AC の通し対応づけを行い、対応は転記注記と各節に記録した。2026-07-28 の supersession note と 2026-11-01 の委譲注記を差異・委譲注記として記録し、原文どおり転記した。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B19 として、項目210 を統合し、FR-216・AC-108 を追記した。対応表は specs/MIGRATION.md を参照。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1927（SPEC-9: インフラ — ビルド配信・Docker UI・組込スキル・フック）の US-3（エージェント起動時の埋め込みスキル配布）・US-4（管理対象 Claude/Codex hook 設定の生成）・US-5（方法論ベースのスキル統合）・US-6（設計フェーズへの DDD 統合）・US-7（アーキテクチャフィードバックループ）の DESIGN ドメイン分を本仕様へ束ねた。根拠は #1927 自身のドメイン分割コメントで、配分先として #1935 が明示されている。本仕様の対象範囲（埋め込みスキル bundle の配布、managed hook 設定の生成と self-heal、方法論ベースのスキル群、Coordination Guidance の生成、health/doctor 基盤）がこの配分に対応する。#1927 の残りの US も全て後継が確定している（US-1 は release-flow、US-2 は docker-devcontainer-ui、US-8 は semantic-search-infrastructure へ束ね）。#1927 は COMPLETED クローズされたもので、不採用ではない。
- v1 r4（2026-12-08、#8149）：原典（Issue #1935 の spec コメント 6623555470 / 6623555809）の現行版に ID つきの定義行があり本ファイルに定義行が無かった 12 件（FR-033h・FR-033i・FR-033j、FR-BC-001〜FR-BC-004、FR-HBIN-011・FR-HBIN-012、SC-033h・SC-033i・SC-033j）を、原典の ID と文面のまま追加した。既存の行は変更なし。
- v2 r1（2026-12-09、#8149）：原典（Issue #1935 の spec コメント 6623555809、「Issue #4267: Provider-specific generated guidance」）で FR-4267-2 の直後に続き、仕様のどこにも無かった「Acceptance: …」の行（FR-4267-1・FR-4267-2 の受け入れ条件と、足してはならないものの列挙。1 行）を、FR-4267-2 の行の末尾へ原文のまま戻した。ID・既存の文面・ほかの行は変えていない。
