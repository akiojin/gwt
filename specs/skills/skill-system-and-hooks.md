---
id: skill-system-and-hooks
title: スキルシステムとフック — 埋め込みスキル配布・managed hooks・guidance 生成
area: skills
version: 25
revision: 1
status: current
depends_on:
  - issue-completion-settlement
issues:
  - 8840
  - 8829
  - 8815
  - 8653
  - 1935
supersedes_issues:
  - 1935
  - 1927
---

# スキルシステムとフック — 埋め込みスキル配布・managed hooks・guidance 生成

> 転記注記：出典は Issue #1935 のコメントに再投稿された SPEC 本体（2026-11-04 再投稿、コメント issuecomment-6623555470 / 6623555809 / 6623556045。本文の節索引と一致することを確認済みで、これを登録済み現行版とする）。原典は本体（US-1〜US-6、FR-001〜FR-033 系、SC-001〜SC-022、NFR-001〜002）に多数の日付付き Update / Addendum が積み重なった形である。機能要件は原典 ID をすべて保持し原典の出現順に転記した（FR-001〜FR-107、FR-014 系・FR-033 系の枝番、FR-101〜FR-107、FR-HUX2-*、FR-HBIN-*、FR-BC-*、FR-PANE-*、FR-WHOOK-*、FR-DISCUSS-4956-*、FR-HBIN-5270-*、FR-4267-*、FR-PUBLISH-5609-*、FR-LC-*。原典の「FR-014e の例外」は契約の部分訂正としてその位置に転記）。成功基準・受け入れ基準（SC-*、SC-HUX2-*、SC-HBIN-*、SC-PANE-*、SC-WHOOK-*、SC-LC-*、チェック形式の AC-3839-H\* / AC-5270-\* / AC-R\*-5270 / AC-901〜907）は AC-001〜AC-107 へ通しで対応づけ、各行に原典 ID を併記した。チェック欄は持ち越さない。非機能要件 NFR-001〜002 と NFR-HBIN-001〜004 は NF-001〜NF-006 へ対応づけた。ID を持たない散文形式の追加要件（#4172、#4195、#4798、#3810 の各 Addendum）は FR-201〜FR-215 を転記時に付番した（対応は当該節に記載）。#4125 の FR-014r 明確化は新 ID を振らず FR-014r の注記として記録した。原典後半の配送証跡記録（2026-11-03 の各 finite slice 配送記録等）は要件ではないため転記対象外とし、状態注記に要約した。 追記（v1 r4）: 上の「原典 ID をすべて保持し」の記述に反して本ファイルに定義行が無かった原典（コメント 6623555470 / 6623555809）の 12 件を、原典の ID と文面のまま収録した。機能要件 9 件（FR-033h・FR-033i・FR-033j、FR-BC-001〜FR-BC-004、FR-HBIN-011・FR-HBIN-012）は原典の出現順の位置に置き、受け入れシナリオ 3 件（SC-033h・SC-033i・SC-033j）は AC への付け替えをせず、受け入れ基準の節の末尾に原典の節名の小見出しで置いた。同じ原典の節の AS-BC-1〜4（Browser-check Addendum の受け入れシナリオ）は収録していない。 追記（v3 r1）: 原典で番号だけ、または ID なしで書かれている受け入れシナリオ・成功基準・受け入れの箇条 82 件を AC-109〜AC-190 として転記時に付番し（各行末に原典の節と番号を記載）、原典が ID を持つ AS-BC-1〜4 と AS-LC-01〜06 は原典の ID のまま、受け入れ基準の節の末尾に収録した（上の「AS-BC-1〜4 は収録していない」はこの版で解消）。2026-05-13 Review closure の closure contract は FR-217 を転記時に付番した。原典の Edge Cases（本体 21 件、US-8 の 6 件、LC の 1 行）と、子 Issue の節で要件の群の後ろに空行をはさんで付く「Acceptance…」「Out of scope:」「Non-goals:」の段落は収録していない。
>
> 差異注記（2026-07-28 supersession note、コメント c3）：FR-022 と FR-014s は SPEC #3273 により既に supersede されている。lane 依存の managed-hook 部分（intake completion stop-check、lane-based guidance selection、reduced skill set、lane-based code-edit guard）は lane 廃止により除去され、Stop チェーンは 8 段から 7 段になった。FR-033i の "Workspace" 語彙はユーザー向け概念についてのみ #3214 FR-036 に supersede される。あわせて、#3248 の FR-020〜023 は INTAKE_WORK_SECTION_EN にのみ存在し #3165 への移設が必要という注意が記録されている。これらは原文どおり転記したうえで本注記で示す。
>
> 委譲注記（2026-11-01 PM curation、コメント c4）：SPEC-3248 の現行 normative baseline は、managed-hook の配布と health/doctor 基盤を本仕様（SPEC-1935）へ明示的に委譲している。
>
> 状態注記：親 Issue #1935 は 2026-11-04 再投稿時点でも OPEN であり、有限 slice 単位で配送が進んでいる（LC source 配送、Codex doctor、Hook repair plan、T-HUX2-022、Hook Center 前提・設定 UI 等が 2026-11-03 に配送記録済み）。T-LC-908 の実 installed actor 受入は未実施として保持され（2026-12-24 に AC-920 へ移した）、旧 #4735 / #3165 / #6576 の FAIL/UNKNOWN・期限・上限は解消済みにされていない。

## 目的と対象範囲

gwt バイナリへ埋め込まれたスキル bundle の Worktree への配布、managed な Claude/Codex hook 設定の生成と self-heal、方法論ベースのスキル群（gwt-discussion / gwt-plan-spec / gwt-build-spec / gwt-arch-review / gwt-register-issue / gwt-fix-issue / gwt-manage-pr / gwt-search / gwt-agent）の契約、Coordination Guidance の生成、managed hook の health/doctor 基盤、provider-scoped な managed asset materialization を定める。

## 対象外

- スキルの解釈そのもの（Claude Code / Codex の責務。FR-003）。
- Board / Workspace の operational content の正本（`crates/gwt-skills/src/coordination_guidance.rs` が正本で、本仕様はその生成・配布契約を持つ）。
- Runtime Daemon 本体（SPEC #2077 が owner。本仕様は移行中の outward surface 契約のみ）。
- #3534 の範囲外事項：Windows full-suite の既存失敗（#3453 が owner）。
- 2026-08-04 Update（Issue #3398）の Out of Scope：A managed copy under `~/.gwt/bin`.
- 2026-08-04 Update（Issue #3398）の Out of Scope：New provider-wide shim scripts or a new hook process layer.
- 2026-08-04 Update（Issue #3398）の Out of Scope：Replacing the existing Codex trust/discovery model.
- 2026-08-04 Update（Issue #3398）の Out of Scope：Completing the unrelated open Hook Center and Codex trust tasks in Phase 22.
- 2026-08-12 Correction（Issue #3510）の Out of Scope：browser `frontend_ready` reconnect replay の terminal snapshot 契約
- 2026-08-12 Correction（Issue #3510）の Out of Scope：`pane.read` の対象 pane snapshot 最適化
- 2026-08-12 Correction（Issue #3510）の Out of Scope：pane lifecycle / approval-state model (Issues #3503 / #3504)
- Phase 29 Addendum（Issue #3830）の Out of Scope：Automatic discovery of an isolated GUI endpoint or minting a capability for an unmanaged shell is out of scope; callers still need a gwt-launched Session.
- Phase 29 Addendum（Issue #3830）の Out of Scope：WebSocket protocol, server principal structure, pane teardown semantics, Issue Monitor policy, and GUI rendering are unchanged.
- Issue #4125 の節の Out of scope：parser/runtime ownership types, persistence format, execution settlement gates, and daemon/Host bridge recovery.
- Issue #5609 の節の Out of scope：other I/O paths, new configuration/locking abstractions, hook content, UI, retained handles, and the separate nextest stress-result defect.
- parser/runtime ownership types, persistence format, execution settlement gates, and daemon/Host bridge recovery.（補完 2026-12-10：原典 spec コメント 6623555809 280 行、「Issue #4125: build lifecycle owner parameter alignment」の「Out of scope:」段落。直前の ID は FR-014r）
- new fallback configuration/state, broad trust, GUI presentation, verification admission, and changes to intentionally pinned private fixture projects.（補完 2026-12-10：原典 spec コメント 6623555809 334 行、「Issue #5270: Stable identity across browser-check and launch」の「Out of scope:」段落。直前の ID は AC-5270-6）
- other I/O paths, new configuration/locking abstractions, hook content, UI, retained handles, and the separate nextest stress-result defect.（補完 2026-12-10：原典 spec コメント 6623555809 350 行、「Issue #5609: Windows atomic managed asset publication」の「Out of scope:」段落。直前の ID は FR-PUBLISH-5609-2）
- restore producer修復、旧第3入力の再開、Work終端意味変更、Normal/ledger writer全体、任意state clear、新API、全skill一般化、parent全体のDone判定。（補完 2026-12-10：原典 spec コメント 6623555809 395 行、「Acceptance Criteria」の「Non-goals:」段落。直前の ID は AC-907）
- existing six-state health display and exact labeled metadata acceptance, with same seven backend cases (no Cartesian expansion), plus one pre-existing CI fixture observing exact Closed(error=None) physical completion. Production hook/UI/owner/trust/lifecycle/guard/threads behavior is unchanged. Review's three intents were addressed and replied on PR #6676. Original d05 normal CI2066PASS/1FAIL and its old coverage, local daemon-source/Node26 trace FAILs, unknown original CI mailbox order, historical4735/3165/6576 FAIL/UNKNOWN and all budgets remain preserved. This record supersedes only the active T-HUX2-022 current-head AC907 pending status; it does not retroactively change any old failure.（補完 2026-12-10：原典 spec コメント 6623555809 452 行、「2026-11-03 T-HUX2-022 finite slice delivered (PR #6676)」の「Scope:」段落）
- durable job/status API、新store/queue/configレイヤ、writer/trust/launch/runtime owner契約の再設計、別owner4777の復元精算修正。（補完 2026-12-10：原典 spec コメント 6623556045 76 行、「2026-11-03 PR6687 review remediation Plan」の「Non-goals:」段落）
- timeout値の増加、global default変更、unknown/rejected時のfallback緩和、test assertionの弱体化、4777の他source取込、branch/cherry-pick/worktree操作、親Issue全体やinstalled own-actorの受入。（補完 2026-12-10：原典 spec コメント 6623556045 93 行、「2026-11-03 repeated coverage failure: bounded existing dependency repair」の「Non-goals:」段落）
- 振る舞いを変えない変更（FR-218〜FR-229）の Out of Scope：新しいスキル、作業種別の分類表、PM 専用の完了条件の一覧、別の台帳、プロジェクト別の配布設定、エージェントの起動・終了を止める新しい制約。
- 振る舞いを変えない変更（FR-218〜FR-229）の Out of Scope：壊れた変更の着地を止める仕組み。マージの条件は各リポジトリの CI と保護規則が持つ（issue-monitor-autonomous-mode の FR-018）。
- 振る舞いを変えない変更（FR-218〜FR-229）の Out of Scope：独立レビューを使えないプロジェクトでの代替証拠。通常の基準すべてに関わるため issue-completion-settlement の所掌とする。
- 着手前の下調べ（FR-231・FR-232）では、入口の質問の追加、毎回の全体調査、新しいスキル・種別表・プロジェクト別設定・別台帳、フック、PM の事前判定や完了条件、時間や理解率の目標を対象外とする。
- 席間監査の運用と自動の独立レビューは、着手前の下調べとして配布する手順の対象外とする。席間監査では監査側が依頼範囲の実物を自分で確認し、既存の監査コメントで根拠を付けて担当へ返す。監査のために `gwt-execute` は起動しない。自動の独立レビュー手順は変更しない。

## 用語

- **managed asset**：gwt が生成・再生成するスキル、コマンド、hook 設定、guidance ファイルの総称。
- **self-heal**：対象を実際に使う準備、hook 発火、明示修復で既存の管理対象を現行形式へ整合する処理。GUI 起動だけでは予約も実行もしない。
- **stable fallback**：managed hook command が指す binary の解決規則（FR-HBIN-001）。worktree-local build を指さない。
- **維持する振る舞い**：その変更で変えないと約束する、外から観測できる振る舞い。出力、エラー、副作用（通知や試行の回数など）を含む。
- **再演**：過去の変更を、変更前の版から同じ依頼でやり直し、手順や条件の有無による結果の差を比べる評価。

## 振る舞い

- US-1: エージェントの起動・再開時に埋め込みスキルを Worktree へ整合させる（P1、実装済み）。
- US-2: ユーザー hook を保持しつつ管理対象 Claude/Codex hook 設定を生成する（P1、実装済み）。
- US-3: 方法論ベースのスキル統合（P1、実装済み）。22 スキルを 9 方法論ベーススキルへ統合する。
- US-4: 設計フェーズへの DDD 統合（P1、実装済み）。
- US-5: アーキテクチャフィードバックループ（P1、実装済み）。
- US-6: Skill-aware autonomous Stop-block（P1、実装済み）。
- US-7: Coordination Guidance Generator（2026-05-13 Update）。Board / Workspace operational body の正本は coordination_guidance.rs の SKILL_BODY_EN で、生成 SKILL.md として両 provider へ配布される。
- US-8: Keep managed-hook governance independent from worktree lifetime（2026-08-04 Update、Issue #3398、P0）。managed hook は worktree-local build ではなく stable fallback を指す。
- US-9: 振る舞いを変えない変更を、既存の実行手順の分岐で進める（2026-12-21 Update、Issue #8815）。席は着手時に「変えないと約束する振る舞いは何か」に答える。約束した部分は、変更前に通ったテストを同じ期待値のまま変更後も通す。意図して変える部分は、従来どおり RED から始める。混合作業では振る舞いごとに分ける。差分が確定したら、変更した既存経路と回答を 1 回突き合わせる。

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

Issue #4125 Addendum（build lifecycle owner parameter alignment）：FR-014r の明確化として、すべての build.start / build.phase / build.complete / build.abort operation は gwt-spec ラベルに関わらず params.spec を owner Issue 番号として使う。同じ owner が lifecycle を通じて保持され、並行する task parameter は導入しない。ownerless standalone task は Issue 紐づき build lifecycle を呼ばず Issue 番号を捏造しない。受け入れは #4125 AC-1〜3。 原文（原典「Issue #4125: build lifecycle owner parameter alignment」の節の箇条）：「FR-014r clarification: All build.start / build.phase / build.complete / build.abort operations use params.spec for the owner Issue number, regardless of the gwt-spec label. The same owner is retained throughout the lifecycle. No parallel task parameter is introduced.」「Ownerless standalone tasks do not invoke the Issue-bound build lifecycle or invent an Issue number; they retain the approved task, TDD, and applicable verification workflow. They acquire a durable Issue only when the existing ownership rules require one.」

Issue #4798 Addendum（Codex hook trust の一致と回収。実行 owner は #4798、AC-1〜7 を受け入れ正本とする）：

- **FR-208**: 現行 Codex CLI の隔離実測で trust identity を確定し、gwt の登録値を一致させる。（原典は ID なし。転記時に付番）
- **FR-209**: 生成 command の厳密一致による所有判定と user opt-out を維持し、disk hook 設定の変更を再登録へ反映する。（同上）（置き換え、2026-12-25 に明記：所有の判定は、生成した command との一致ではなく、所有台帳の記録との一致で行う。利用者が gwt のフックを消した場合は不足分を登録し直し、この再登録のオプトアウトは設けない。後継は skills/hook-registration-ownership FR-012・FR-013・FR-016。利用者が無効にした状態を保つことは FR-018 が持つ。削除せず明記して残す）
- **FR-210**: managed worktree の既存 trust revoke/cleanup 経路で、その worktree 固有の hook trust を回収できること。既に path が消失した対象も扱い、別 worktree / root checkout の hook state は保持する。（同上）
- **FR-211**: 不一致診断は key と expected/stored hash を示し、既存 launch error_message 経路に載せる。（同上）
- **FR-212**: 1万件規模の config、再登録、回収、不一致を CLI 非依存の回帰試験で検証する。生成 command 本体と他 provider は対象外。 #4798 AC-2 clarification: Codex の hook trust key は発見パスの絶対・字句正規化表記を使い、symlink を canonicalize しない。キーを別 alias へ変えて hash 一致を無効化しない。（同上）

Issue #3810 Addendum（Windows Codex hooks と gwt repository の追跡方針。実行 owner は #3810）：

- **FR-213**: Windows command は配送済み EncodedCommand を正とし、commandWindows override 案は採用しない（PM再裁定）。既存の環境変数優先、missing binary fail-open、POSIX生成とtrustを維持する。（原典は ID なし。転記時に付番）
- **FR-214**: gwt repository の `.codex/hooks.json` は各ホストで生成するローカル設定として追跡解除し、このrepositoryの `.gitignore` で除外する。汎用generator・`git_exclude.rs`・他projectの追跡選択は変更しない。（同上）
- **FR-215**: AC-6は生成・再生成によってこのrepositoryにtracked差分が出ないことで受け入れる。repo実体依存テストを追跡しない方針の検査へ置換し、fresh repositoryの既存materialization試験を維持する。README両言語にこのrepositoryの方針を記載する。Windows実機Codex起動のAC-5は #4896 へ分離し、本ownerの完了条件に含めない。（同上）

2026-05-13 Update: Coordination Guidance Generator (US-7) の「2026-05-13 Review closure」：

- **FR-217**: The closure contract is: `render_skill_md()` renders `SKILL_BODY_EN`, `SKILL_BODY_JA` remains a translation aid only, the generated text explicitly documents `--broadcast`, and it states that omitting `--broadcast` keeps the post scoped to the current workspace and mentions.（原典は ID なし。転記時に付番）

## 機能要件

以下は原典の出現順の転記である（本体、2026-04-20〜2026-11-03 の各 Update / Addendum の順）。

- **FR-001**: `.claude/skills/` と `.claude/commands/` 配下のすべてのスキル/コマンドファイルが、ビルド時に `include_dir` クレートを使用して gwt バイナリへ埋め込まれる。Codex 向けには `.codex/skills/` へ Claude と同一のスキル bundle を配布する。Claude/Codex hook script bundle は保持しない。
- **FR-002**: `build.rs` がコンパイル時に `serde_yaml` を使用してすべての `SKILL.md` の YAML フロントマターを検証する。不正な YAML があればファイルパスとエラー詳細を伴ってビルドが失敗する。（v7 補足：構文に加え、読み込みに必要な `name` と `description` も検証する。FR-230）
- **FR-003**: TUI 設定画面における `BuiltinSkill` enum、`SKILL_CATALOG` 定数、`register_builtins()` 関数、および `skill_fields()` は削除される。スキルの解釈は gwt ではなく Claude Code / Codex の責務である。
- **FR-004**: gwt は新規 Agent、手動再開、自動復元、PM の起動準備で、解決した対象の Git 転送と、要求された provider および既存の管理対象をプロセス開始前に整合する。PM の Git は実 checkout、provider は PM runtime を使う。共有 JSON は [登録の所有権](hook-registration-ownership.md) に従い、初回も利用者の登録順、信頼、明示無効を保持する。
- **FR-004a**: refresh / 起動準備 は、旧 `.claude/hooks/scripts/gwt-*.mjs` または `.codex/hooks/scripts/gwt-*.mjs` が残っている場合、それらを stale managed asset として削除し、再配布してはならない。（2026-12-25 補足：フックの定義の書き換えと削除は、名前の形ではなく所有台帳で決める（skills/hook-registration-ownership FR-012・FR-013）。本行の削除の対象は、gwt が自分で置いたと確かめられるファイルに限る）
- **FR-004b**: Agent 準備では pristine project でも対象に必要な `info/exclude` と hook を補完する。gwt が worktree を解決して新規シェルを開始する場合は Host / Docker とも対象の Git 転送だけを準備する。provider 設定、trust、スキルには触れず、利用者の Git hook（実行不可を含む）と外部 hooksPath を保全する。再接続、表示、解決失敗、準備前の取消では整備しない。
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
- **FR-014n**: 管理対象 `Stop` チェーンは既存 hook（`runtime-state` → `forward` → `coordination-event` → `board-reminder`）の後段に、skill 単位で独立した handler (`skill-discussion-stop-check` / `skill-plan-spec-stop-check` / `skill-build-spec-stop-check`) を追加登録する。ユーザー hook と共存し、共有型付きビルダー (FR-011) が Claude / Codex 両方に同一エントリを生成する。（v16 補足：確認は `coordination-event` と `board-reminder` より先に行う。止めたターンでは後の 2 つを動かさない。FR-235）
- **FR-014o**: 各 skill-stop-check handler は stdin JSON の `stop_hook_active:true` を検知したら無条件に `HookOutput::Silent` を返す（ビルトイン暴走ガード）。
- **FR-014p**: `skill-discussion-stop-check` は `.gwt/discussion.md` の `[active]` proposal と `Next Question` を `crates/gwt-core/src/discussion_resume.rs` の既存 parser で読み、`[active]` かつ非空 `Next Question` が一つでも残っていれば `StopBlock` を返す。LLM は `gwt discuss resolve|park|reject --proposal <id>` / `gwt discuss clear-next-question --proposal <id>` で state を書き換えて exit できる。
- **FR-014q**: `skill-plan-spec-stop-check` は `.gwt/skill-state/plan-spec.json` の `{active, session_id, phase, owner_spec}` から完了判定する。LLM は `gwt plan start|phase|complete|abort` で state を書き換える。
- **FR-014r**: `skill-build-spec-stop-check` は `.gwt/skill-state/build-spec.json` の `{active, session_id, phase, owner_spec}` から完了判定する。LLM は `gwt build start|phase|complete|abort` で state を書き換える。
- **FR-014s**: `gwt-register-issue` / `gwt-fix-issue` / `gwt-issue-search` / `gwt-search` / その他短期 skill は Stop-block 対象外で、対応する handler を managed Stop チェーンに登録しない。
- **FR-014t**: skill-stop-check handler は state の `session_id` が現在 session と異なる場合 `Silent` を返し、他 session の進行を妨げない。ただし、停止した CLI の会話 ID が、その skill を始めた session に記録された会話 ID と一致する場合は、session やプロセス系譜を取れなくても block する（オーナー裁定37、2026-12-13）。会話 ID が両方とも分かり、一致しない場合は `Silent` を返す。
- **FR-014u**: state file (`.gwt/discussion.md` / `.gwt/skill-state/*.json`) のパース失敗や I/O エラーは `Silent`（fail-open）とし、Stop を不意に block しない。
- **FR-016**: `gwt-discussion` が DDD ドメイン発見を実行する。
- **FR-017**: `gwt-discussion` が SPEC 粒度判定のために BC 境界チェックを使用する。
- **FR-018**: `gwt-plan-spec` が SDD アーキテクチャ設計を実行する。
- **FR-019**: `gwt-build-spec` が TDD Red-Green-Refactor ループを提供する。（v6 補足：維持する振る舞いの部分は RED を求めず、FR-218〜FR-223 に従う。現行の入口は `gwt-execute`）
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
- **FR-033f**: AGENTS.md の `<!-- BEGIN gwt managed skills --> ... <!-- END gwt managed skills -->` ブロックは `gwt-*` prefix を持つスキルのみを列挙する。`.claude/skills/` に存在する非 `gwt-*` スキル（例: `tui-design`）は `include_dir` により bundle されるが、managed skill カタログには列挙されず、Skill tool の trigger 経由でのみ呼び出されるローカルスキルとして扱う。（廃止済み、2026-12-25 に明記：AGENTS.md へ管理ブロックを書くことをやめた（オーナー裁定 2026-12-08）。スキルの一覧は生成するスキルの側に持つ。後継は skills/hook-registration-ownership FR-036。削除せず明記して残す）
- **FR-033g**: managed skill catalog に掲載されるスキルは `.claude/commands/<name>.md` を必ず備え、`/gwt:<name>` として呼び出し可能でなければならない。コマンド実体のない skill name を managed catalog に列挙してはならない。
- **FR-033h**: Managed agent guidance injected by gwt hooks must state that project `AGENTS.md` files are local to the current repository and must not be overwritten by gwt repository guidance.
- **FR-033i**: Managed agent guidance must preserve target-project instructions as the source of truth while adding only gwt-specific coordination rules needed for Board, Workspace, Start Work, and Launch Agent operation. ※2026-07-28 supersession note により、本項の "Workspace" 語彙はユーザー向け概念についてのみ #3214 FR-036 に supersede される（冒頭の差異注記を参照）。
- **FR-033j**: Managed agent guidance must tell agents not to manually create, switch, or delete Git branches/worktrees with commands such as `git checkout -b`, `git switch -c`, `git branch -D`, or `git worktree add/remove`; Git environment creation belongs to Start Work / Launch materialization.
- **FR-033k**: `gwt-agent` pane discovery/read/lifecycle guidance must use the canonical `gwtd pane list`, `gwtd pane read <id> [--lines <n>]`, and `gwtd pane close <id>` surface. Distributed skills must not instruct agents to run a bare `pane` command.
- **FR-033l**: `gwt-agent` must resolve the `gwtd` executable through `GWT_BIN_PATH`, PATH, then a repo-local `target/debug/gwtd` fallback before invoking pane commands.
- **FR-033m**: `gwtd pane` must inspect the live GUI workspace through the existing gwt WebSocket contract derived from `GWT_HOOK_FORWARD_URL`, with `GWT_PANE_WS_URL` available as an explicit override for tests and diagnostics.
- **FR-033n**: Pane read/close support must not reintroduce direct pane messaging; agent-to-agent coordination remains Board-first.
- **FR-033o**: Launch Agent materialization writes only the selected agent provider assets. Claude Code uses `.claude/skills/gwt-*`, `.claude/commands/gwt-*`, and `.claude/settings.local.json`; Codex uses `.codex/skills/gwt-*` and `.codex/hooks.json`; OpenCode uses `.gwt/opencode/`, including `.gwt/opencode/skills/gwt-*`; OpenClaw uses `.gwt/openclaw/`, including `.gwt/openclaw/skills/gwt-*`, which its generated config names in `skills.load.extraDirs`; Hermes uses `.gwt/hermes/config.yaml`, `.gwt/hermes/agent-hooks/`, and `.gwt/hermes/skills/gwt-*`. Gemini, Copilot, and custom agents do not create a new managed provider surface.
- **FR-033p**: `gwt-skills` exposes a provider-targeted managed asset API so distribution, pruning, and `info/exclude` generation can be selected without depending on `gwt-agent` types.
- **FR-033q**: Hook front door self-heal refreshes only already-existing managed provider surfaces in the worktree. It must not create new Claude/Codex/OpenCode/OpenClaw/Hermes surfaces merely because a hook ran.
- **FR-033r**: `.git/info/exclude` managed blocks are provider-scoped for scoped refresh. They include only placed provider generated paths plus `.gwt/discussion.md`, keep the provider paths that the current managed block already holds (the file is shared by every worktree of the repository, so another worktree may have placed them; the old broad block is not a source), always include the generated `docker-compose.gwt.override.yml`, preserve user entries, and migrate the old broad `# BEGIN gwt managed local assets` / `# END gwt managed local assets` block. `.codex/hooks.json` remains user-owned for tracking policy and is not auto-excluded.
- **FR-033s**: Skills for OpenCode, OpenClaw and Hermes are managed under `.gwt/<provider>/skills/gwt-*`. Non-`gwt-*` directories there are not gwt-managed and must not be pruned during a refresh.
- **FR-101**: `crates/gwt-skills/src/coordination_guidance.rs::SKILL_BODY_EN` is the single canonical English source of the Board / Workspace operational body; `SKILL_BODY_JA` may exist only as a localized translation aid and must not be rendered by `render_skill_md()`. Body content must include kind taxonomy (`--kind status` / `decision` / `claim` / `next` / `blocked` / `handoff`), audience selection (`--mention user:` / `agent:` / `session:` / `branch:`), explicit repo-wide `--broadcast` semantics, the rule that omitting `--broadcast` keeps workspace/mention scoping, body shape fields (`Current state` / `Reason` / `Next` with Japanese examples allowed for Board bodies), `gwtd workspace update --title-summary`, tool-unit post prohibition, the `AGENTS.md or CLAUDE.md` independence declaration, and the prohibition on manual git branch / worktree operations.
- **FR-102**: `generate_coordination_guidance_for_claude(worktree)` and `generate_coordination_guidance_for_codex(worktree)` write a SKILL.md file containing YAML frontmatter (`name: gwt-coordination`, `description: Use proactively at the start of every conversation in any gwt-managed worktree, regardless of project AGENTS.md / CLAUDE.md content. ...`), the canonical body, and `<!-- gwt-managed-begin -->` / `<!-- gwt-managed-end -->` markers via `write_text_atomically` (durable rename, idempotent overwrite).
- **FR-103**: `materialize_managed_gwt_assets_for_targets` invokes `generate_coordination_guidance_for_claude` for the ClaudeCode target and `generate_coordination_guidance_for_codex` for the Codex target, alongside the existing `generate_settings_local` / `generate_codex_hooks` calls. Initial scope excludes OpenCode / OpenClaw / Hermes (they live under different home roots and can be added in a follow-up).
- **FR-104**: gwt's `AGENTS.md` must not contain the operational duplicates that previously lived in `### Board 運用 (SPEC-1974)`. The 適用範囲 clause must point to the three injection mechanisms (managed hooks / generated guidance / launch context) and reference the canonical source path `crates/gwt-skills/src/coordination_guidance.rs` plus the `.claude/skills/gwt-coordination/SKILL.md` and `.codex/skills/gwt-coordination/SKILL.md` skill paths.
- **FR-105**: Existing managed targets receive the current skill bundle on their next applicable agent launch or resume, without a migration command.
- **FR-HUX2-001**: gwt must expose a managed hook status model per agent/worktree including installed/active events, last observed event/time, runtime sidecar path health, pending discussion/goal state, effective hook binary path/version/skew, provider discovery/trust state, managed asset freshness, and self-heal actions attempted/results.
- **FR-HUX2-002**: The Agent/Work surface must show a compact hook health strip for active agents with one of `ready`, `needs attention`, `self-healed`, `degraded`, `inactive`, or `waiting for first hook event`.
- **FR-HUX2-003**: The hook doctor must audit managed hooks, and gwt must repair what it can by itself and show what it cannot repair on the tool's row (specs/core/tools-and-accounts.md FR-030; there is no screen for it, owner decision 2026-12-25). The audit covers: materialized Claude/Codex assets, Codex trust entries, linked-worktree discovery path, `GWT_BIN_PATH` / `GWT_HOOK_BIN` / generated command effective binaries, and opt-in timing profile path.
- **FR-HUX2-004**: CLI/Board support must provide a hook status/doctor JSON operation or command that reports the same status model and can run safe repair for gwt-managed entries only.
- **FR-HUX2-005**: Managed hook recovery must detect missing/stale managed assets, stale temporary/bunx/installed binary paths, Codex trust mismatch, missing enabled `codex_hooks`, linked-worktree discovery mismatch, and delayed or missing `SessionStart`, then either self-heal or surface a precise action.
- **FR-HUX2-006**: Hook latency/noise budgets must be enforceable: diagnostics stay out of hook stdout, reminders are throttled or aggregated, and opt-in timing records remain in `GWT_HOOK_PROFILE_PATH`; status surfaces show slow handlers from profile data when available.
- **FR-HUX2-007**: `workflow-policy` blocks must be actionable and consistent with AGENTS/SPEC gates: read-only exploration remains allowed, transport/bookkeeping exceptions stay explicit, and mutating implementation work is blocked until Workspace identity, pending Goal Start state, owner Issue/SPEC, and SPEC plan/tasks readiness are satisfied or an explicit bypass applies.（一部置き換え、2026-12-25 に明記：担当の Issue／SPEC が決まるまで変更を止める部分は廃止済み。gwt は Issue の結び付きを理由に操作を止めない（実装からは #3245 で除去済み。specs/core/execution-gate-removal.md）。読み取りだけの操作を許すことなど、ほかの部分は有効。削除せず明記して残す）
- **FR-HUX2-008**: Provider/runtime fields that may be missing, especially Codex tool-use session ids and delayed `SessionStart`, must remain fail-open for hook exit behavior and must not create user-visible hook protocol noise when persisted session metadata can preserve continuity.
- **FR-HUX2-009**: Existing sessions that still call an installed or older `gwtd` binary must be described as release/new-session bounded. The doctor surface must show binary skew rather than silently assuming the running hook path is current.
- **FR-106**: `discussion.update` は対象 proposal の正規日付見出し（`## YYYY-MM-DD — <title>`）から次の正規日付見出しまでだけを置換境界とする。Summary / Evidence / Discussion TODO 内の任意 H2 は entry 本文として保持する。
- **FR-107**: 同じ proposal を繰り返し更新しても日付見出しと active proposal は 1 件に収束し、後続の日付付き proposal を変更または削除しない。日付を渡さない更新は、同じタイトルで、同じセッションが記録した、`completed`・`promoted` でない entry があれば、その一番新しい日付の entry を更新する。無ければ今日の日付で始める。
- **FR-HBIN-001**: Managed-hook generation must use a dedicated stable-fallback resolver that is separate from the launch resolver. Automatic resolution order is installed application, stable PATH, then literal `gwtd`; worktree-local build candidates and bunx temporary candidates are rejected.
- **FR-HBIN-002**: Host launch must retain the existing development contract: a checkout build may populate `GWT_BIN_PATH`, and a caller-provided value continues to win through `or_insert`.
- **FR-HBIN-003**: Claude, Codex, OpenCode, OpenClaw, and Hermes command templates must use runtime `GWT_BIN_PATH` with the generated stable fallback and preserve their existing provider-specific fail-open behavior.
- **FR-HBIN-004**: One canonical cross-platform predicate must identify worktree-local `target/debug` and `target/release` binaries and be reused by generation, health audit, launch preparation, and doctor repair.
- **FR-HBIN-005**: Managed-hook health must parse POSIX, PowerShell, JavaScript, and Hermes runtime selectors, deduplicate repeated event findings, and report stale or missing fallback binaries on the corresponding linked-worktree Work row.
- **FR-HBIN-006**: GUI bootstrap must not schedule, audit or repair hooks in the startup directory or from the inventory, even in deferred or periodic tasks. Keep the inventory for indexing, restoration and generation cleanup. Prepare only resolved launch targets. A required preparation failure identifies its target and cause and prevents that process from starting. GUI startup and independent launches continue.
- **FR-HBIN-007**: `hook.doctor --repair` must use the same scoped `GWT_HOOK_BIN` override and stable resolver as normal materialization.
- **FR-BC-001** — Generation/runtime separation: Browser-check MUST set a stable public `GWT_HOOK_BIN` for persisted managed-hook generation. Exercising edited hook behavior MUST use runtime-only `GWT_BIN_PATH`; the generated fallback MUST never be the checkout sibling.
- **FR-BC-002** — Old-checkout compatibility: The generated browser-check guidance MUST pass the stable generation pin in a form already understood by pre-Phase-24 checkout binaries, so running an old debug GUI cannot restore a worktree-local fallback.
- **FR-BC-003** — Fail-open stable fallback: Prefer an installed/public `gwtd`; when none is available, use the stable logical command `gwtd`, never `<worktree>/target/{debug,release}/gwtd`. Missing runtime resolution remains fail-open.
- **FR-BC-004** — Post-launch convergence proof: Browser-check MUST verify that existing provider configs contain runtime indirection and no foreign/current worktree build fallback before handing a URL to the user. A mismatch is a verification blocker, not a badge to hide.
- **FR-HBIN-008**: Every managed hook atomic write must use a staging path unique to the individual write operation while remaining in the destination directory, so same-process concurrent resume and cross-process materialization cannot collide before atomic rename.
- **FR-HBIN-009**: Managed-hook health tests that validate a specific fallback or status classification must explicitly control GWT_HOOK_BIN and PATH; ambient launch authority must not change deterministic expectations.
- **FR-HBIN-010**: Concurrent regeneration failure must not be hidden by retrying ENOENT. The writer must remove the shared staging-name collision at its source and leave no staging files after successful completion.
- **FR-HBIN-011** (#3567): The stable-fallback resolver of FR-HBIN-001 decides per destination file, not per process. A destination that git tracks receives the canonical portable fallback `gwtd` so materialization converges on the committed bytes; an absolute path of any kind — a worktree-local build output, an installed application path, a Windows per-user install path — must never be written into a tracked file. Untracked, machine-local destinations keep the absolute pin of FR-HBIN-001.
- **FR-HBIN-012** (#3567): During the targeted preparation of FR-HBIN-006 a process-global `GWT_HOOK_BIN` is generation authority only for the checkout that owns it. When the resolved binary is a build output of one checkout (`<root>/target/[<triple>/]{debug,release}/gwt[d]`), it may be written only into destinations under that same `<root>`; every other destination falls back to the canonical `gwtd`.
- **FR-PANE-001**: `pane.list` は capability-authenticated agent WebSocket 上の project-scoped observation request を使用し、terminal snapshot の mutex 取得・scrollback 整形・base64 化を実行せずに一覧を返さなければならない。
- **FR-PANE-002**: agent pane scope は一覧観察でも server-side principal から project を決定し、他 project の window を返してはならない。client payload の path や Session claim を authority に使用しない。
- **FR-PANE-003**: `pane.list` の失敗診断は connect / send / backend response wait のどの段階で失敗したかを識別できなければならない。timeout 値の単純延長を根本修正として扱わない。
- **FR-WHOOK-001**: Managed-hook regression fixtures must serialize command values as JSON data. Windows drive separators, non-ASCII profile names, spaces, and 8.3 TEMP spellings must not make the fixture invalid JSON.
- **FR-WHOOK-002**: Launch preparation and repair tests must validate the existing managed-hook health semantics rather than a POSIX-only command substring. POSIX `command -v` and PowerShell `try`/`catch` remain equivalent host-native fail-open guards.
- **FR-WHOOK-003**: Pull-request CI must execute the strict `gwt` / `gwt-core` Clippy surface on native Windows and must execute the deterministic launch preparation regression on native Windows.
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
- **FR-HBIN-5270-1**: Browser-check must obtain its automatic fallback from the same managed-assets resolver used by GUI launch and resume, hook front-door regeneration, and doctor repair. Doctor exposes that selected fallback additively; read-only selection must not register trust or rewrite hooks. Explicit valid generation pins, tracked-file sanitization, foreign-build protection, and runtime GWT_BIN_PATH precedence remain unchanged.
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

- **FR-216**: 設定の「This project」に、利用者のスクリプトを登録する場所を置く。監査と修復（FR-HUX2-003）は、この場所に置かない。登録したスクリプトが無くなったか、実行できなくなった時は、その行に理由を出す。登録では、タイミングの選択とスクリプトの指定ができる（#7007 項目210）。
- **FR-236**: 利用者のスクリプト（FR-216）を動かす時は、セッションの開始時、ツールを使う前、ツールを使った後、担当が答え終わった時、の 4 つから選べる。どれも、gwt は始めるだけで待たないので、スクリプトの結果で操作は止まらない。ツールを使う前のものは、gwt がその操作を通した後にだけ動く。行ごとに入り切りでき、切った行は一覧に残る。前に登録したものは、入のまま続ける。
- **FR-233（ほかのツールとのつなぎ）**: OpenCode、OpenClaw、Hermes Agent のつなぎは、Claude Code と Codex のフックと同じことを gwt に届ける。(1) セッションの始まり、利用者の発言の原文、ターンの終わりと最後の返事を届ける。サブエージェントのターンと、gwt が続きを頼んだ文は、利用者の発言として届けない。(2) gwt が渡す文脈は、そのツールが受け取る形と場所で渡す。セッションの始まりに文脈を受け取らないツールでは、次の発言と一緒に渡し、捨てない。(3) gwt がツールの実行を止めたときは、どのツールでも止まる。(4) gwt がターンの終わりを止めたときは、止めた理由を渡して続きを始める。シェルのフックからターンを始められない Hermes Agent では、gwt が作るプラグインが始める。利用者が止めたターンは続けない。(5) 起動した時の最初の指示は、1 回答えて終わる形ではなく、対話の最初のターンとして始める。(6) ツールの版が上がったときに形が変わる部分なので、使っている名前と形は、つなぎのコードの近くのテストで固定する（2026-12-25 のオーナー決定により、OpenCode、OpenClaw、Hermes Agent は対応ツールではない。前に書き出した物は残し、新しくは書き出さない。後継は specs/core/tools-and-accounts.md の FR-055）
- **FR-234（リポジトリが決める直接操作の抑止）**: gwt の PreToolUse は、リポジトリが追跡ファイル `.codex/gwt-direct-bans.json` の `bans` に挙げた直接操作を、Codex の Bash の呼び出しで拒否する。挙げられるのは `ENV`、`RESET`、`CLEAN`、`STASH` の 4 つで、対象の形は #8670 の裁定76 で導入した補助スクリプトと同じにする。(1) ファイルの無いリポジトリでは何も拒否しない。gwt がこのファイルを作ったり、ほかのプロジェクトへ配ったりしない。(2) ファイルはあるが読めないときは、4 つとも拒否する。(3) リポジトリ独自のフックを要しないので、作業場所ごとのフックの承認を待たない。gwt は、利用者の代わりにほかのフックを承認しない。(4) gwt のリポジトリは、独自の Codex のフックを持たない。Codex は新しい作業フォルダーごとにその承認を人に求め、担当がそこで止まるためである。
- **FR-235（ターンの終わりの届け方）**: gwt は、本当に終わったターンだけを終わりとして扱う。(1) Stop の確認は、Board への終わりの掲示と催促より先に行う。確認が続きを求めたターンでは、どちらも行わない。(2) ツールが答えを受け取れない終わり方（OpenClaw の `agent_end` と `session_end`、Hermes Agent の `on_session_end`、利用者が中断したターン）は、確認が残っていても止めず、終わったものとして記録する。残った確認は次のターンに持ち越す。(3) Stop の記録がロック待ちの時間切れになっても、確認は行い、その後で 1 回だけ記録し直す。その間に新しいイベントが記録されていれば、書き換えない。(4) Claude Code で失敗または中断した道具の呼び出しは、その呼び出しの終わりとして記録する。Claude Code はこれを `PostToolUse` ではなく `PostToolUseFailure` で知らせるので、gwt は両方を登録する。(5) 催促の既読の位置と間隔の印は、利用者の発言の処理が時間切れに近くても保存する。
- **FR-237（エラーと割り込みで終わったターン。オーナーの発言 2026-12-27「止まった時に、理由をもとに適切な処理を流す感じ」「Claude Codeでは専用の停止フックがあるのであれば、それで対応してくれてよい」）**: Claude Code は、API のエラーでターンが終わると `Stop` の代わりに `StopFailure` を、人やセッションがターンを切ると `Interrupt` を出す。gwt は両方を、理由を絞らずに受け、画面を持つ側へ渡す。(1) **渡し方**: 作業場所の設定ファイルには書かず、gwt が起動する時に、版が分かった Claude Code にだけ起動の設定で渡す。`StopFailure` は 2.1.78 以上、`Interrupt` は 2.1.335 以上。2.1.100 までの Claude Code は、知らないフックの名前が 1 つあると設定ファイルを丸ごと読まず、gwt のほかのフックも効かなくなるため。(2) **エラーで終わった時**: Claude Code が言った理由を持ち、担当を待機中にして、その言葉を出す。次のターンのフックが届いたら忘れる。自分で過ぎる理由（`server_error`、混雑の `rate_limit`、`max_output_tokens`）では、60 秒後に 1 回だけ、続けるように伝える。最後まで終えたターンが無いうちに、また同じように止まったら、もう伝えない。人にしか直せない理由（サインイン、支払い、アカウントの停止、組織の制限、モデル、断られた依頼）と、名前の無い理由では伝えない。(3) **契約の上限**: `rate_limit` は、混雑と契約の上限の両方で届く。画面か、`StopFailure` に付いた言葉に契約の上限の断りがあれば、待たずに止まったものとして、specs/usage/provider-usage-and-rate-limits.md FR-054 で決める。断りが後から出た時も、出た時点で決める。断りが無い間は、上限とはしない。(4) **割り込み**: 人が切った時（`source` が `user`）は、担当を「動いていない」とし、記録にも残す。gwt の起動し直しでは、続けるように伝えない。待っていた 1 回の続けも取りやめる。セッションやシステムが切った時は、割り込みとして扱わない（gwt の終わりで切れたターンは、続けるように伝える）。(5) どちらも Stop の確認と利用者のスクリプトを動かさない。`StopFailure` は状態の記録も変えない。(6) `StopFailure` を出す Claude Code では、画面に残った前のエラーの文だけで止まったとは決めない。会話を開き直した時に描き直された文は、モデルが答えるか、新しいエラーが届くまで、前の時の物とする。サインインし直して続けるように伝えた後は、長く考えていても、古い文で止まったと決めない。同じエラーがもう一度届いたら、また止まったとする。(7) 合図の無い道具、前の版の Claude Code、版の分からない Claude Code（コンテナの中を含む）は、これまでどおり画面の文で見分ける。
- **FR-238（案内を新しくする間も、読めるままにする）**: gwt がスキルを置き直す時は、これから書き直す物を先に消さない。`gwt-coordination` と、PM の `gwt-pm` のように gwt が作るスキルは、フォルダーを残し、ファイルを 1 つずつ置き換える。もう無くなったファイルだけを消す。1 つのファイルは、別の名前で書き終えてから置き換える。中身が同じ物には書かない。同じ作業場所で動いているセッションが、その間にスキルを読んでも、いつも全部そろった前の物か新しい物を読む。

### 振る舞いを変えない変更の分岐（2026-12-21、Issue #8815）

背景：`gwt-execute` は 3 つのモードすべてで、失敗するテストを先に書くことを求める。振る舞いを変えない変更には正しく失敗するテストがないため、この手順に従えない。FR-218〜FR-226 は席の手順（第1段）、FR-227〜FR-229 は PM の完了認定への昇格（第2段）を定める。

- **FR-218**: `gwt-execute` は、design-gated・direct・standalone の 3 モードに共通の手順として、維持する振る舞いの部分に使う分岐を 1 つ持つ。新しいスキルは作らない。担当 Issue がない standalone でも同じ分岐を使い、記録のためだけに Issue や台帳を作らない（記録先は FR-222）。
- **FR-219**: 分岐の入口は、着手時に席が答える 1 問「この変更で、変えないと約束する振る舞いは何か」とする。コミットの種別、件名、変更行数では判定しない。約束がない作業には分岐を使わない。混合作業では、約束した部分だけに使う。PM による事前の種別判定は求めない。
- **FR-220**: 維持する振る舞いの部分は、次の順で進める。(1) その振る舞いを観測する既存テストを、変更前の版で通す。(2) 観測が欠けている振る舞いにだけテストを足し、変更前の版で通す。(3) 小分けに変更し、同じテストを同じ期待値のまま通す。既存テストで足りる場合はテストを足さない。観測方法（操作の仕方や対象の指定）の変更は、期待する結果の変更と分けて記録する。テスト行の差分はレビュー箇所の目印に限り、期待値変更や合否の自動判定には使わない。
- **FR-221**: 意図して変える振る舞いの部分は、従来の RED → GREEN で進める。変更前から失敗しているテストを、維持した証拠にしない。変更前の版での成功を RED と記録しない。
- **FR-222**: 維持する振る舞いは、既存の仕様の基準があればその ID を参照し、なければ担当 Issue の受け入れ条件に 1 行で書く。担当 Issue がない standalone の場合は、着手時に記録する既存のタスク受け入れ条件に 1 行追記する。変更前後の版、テストと結果、意図した差、未確認の点は、既存の PR と検証の記録に残す。
- **FR-223**: 席は、差分が確定して最終検証を始める前に 1 回、変更した既存経路の出力・エラー・副作用を FR-219 の回答と突き合わせる。「約束なし」と答えた場合も行う。その後に本番コードが変わったときは、変わった部分だけをやり直す。新しく足しただけの経路は対象にしない。漏れがあれば着手時の回答を更新し、変更前の版で観測する。意図した差なら受け入れ条件に明記する。変更前の版を観測できない場合は「未確認」と記録し、維持できたとは書かない。
- **FR-224**: 席は、元に戻せる範囲の最小の変更案を記録して続行する。公開契約の変更など、元に戻しにくい判断だけ承認を求める。
- **FR-225**: 「同じ形の繰り返しが 3 回以上になるまで抽象化しない」と「残骸は参照がないと確かめてから消し、再びテストする」は推奨とし、完了条件にしない。
- **FR-226**: 分岐は Claude と Codex の両方へ同じ内容で配る。gwt リポジトリの AGENTS.md は `refactor` にも RED を求めているため、分岐の配布と同じ変更で整合させる。他プロジェクトの指示ファイルは書き換えない。
- **FR-227**: PM の完了認定に加える条件の候補は「適用対象の各基準で、変更前と着地内容に対応する版の観測が同じ期待を満たし、未説明の差異が残っていないこと」とする。目的は着地後の誤完了の防止であり、着地の阻止ではない。独立レビューは、テストがその振る舞いを実際に観測しているかを判定し、PM はその結果と証拠の対応を確認する。証拠が足りなければ再検証、違反なら修正を手配する。既存の証拠で補える記入漏れだけを理由に認定を保留しない。FR-229 で昇格が決まるまでは、この候補を認定に使わず、issue-completion-settlement も変更しない。
- **FR-228**: 昇格の前に、席の手順（FR-218〜FR-223）と PM の認定（FR-227）の効き目を、再演で別々に評価する。席の手順は、分岐の有無で、既知の不具合を防げたか、着地前に見つけたかを比べる。PM の認定は、分岐を使った同じ成果物と証拠に対し、従来の条件なら閉じたものを正しく未認定にできたかを比べる。第1段だけで誤完了を防げており、PM の条件で新たに防げた例がなければ、第1段だけで十分と判断する。どちらも、正しい変更で増えた不要な保留・停止と追加時間を並べて示す。判定者には、後で不具合が見つかった変更かどうかを知らせない。件数と合格の目安は、使える事例の数と判定のばらつきを確かめてから、再演の計画で決める。着地件数などの前後比較は、運用の負担の観測に限って使う。
- **FR-229**: 第2段への昇格は、FR-228 の結果を添えてオーナーが決める。第1段だけで十分な場合は昇格しない。昇格前に対象事例が不足する場合は、推奨のまま判定を延期する。昇格時に見直し日を決める。昇格後の見直しで対象案件が足りなければ判定を保留し、条件を維持して見直し日を延ばす。対象が十分あって防いだ例がなければ推奨へ戻す。誤った保留が防いだ例に見合わなければ、推奨へ戻すか条件を狭める。昇格・変更・取り下げを、進行中の作業へさかのぼって適用しない。

### SKILL.md の読み込みに必要な項目のビルド時検証（2026-12-21、Issue #8829）

- **FR-230**: `crates/gwt-core/build.rs` は FR-002 の構文検証に加え、SKILL.md の frontmatter が `name` と `description` を空でない文字列で持つことを検証する。gwt は同じスキルを Claude Code と Codex の両方へ配り、Codex はこの 2 項目を必須とする（Claude Code ではどちらも任意）ため、gwt 共通スキルのビルド規則とする。欠けていれば、ファイルパスと欠けた項目を伴ってビルドを失敗させる。frontmatter のない SKILL.md も失敗とする。検証対象は、git が使える場合は `git ls-files -z -- '.claude/skills/*/SKILL.md'` の一覧とする。pathspec の `*` は `/` にも一致するため、`.claude/skills/example/inner/SKILL.md` のような入れ子も含む。パスは引用・エスケープされない形で受け取る。追跡済みで作業ツリーから消えたファイルは配布されないため対象外とし、それ以外の読み取りエラーはファイルパスを伴ってビルドを失敗させる。git が使えない場合は、`.claude/skills` 直下の各ディレクトリ（直下のシンボリックリンクはそのリンク先）にある `SKILL.md` とし、入れ子は対象にしない。どちらの場合も、検査対象の一覧を作る段階で起きたエラー（`.claude/skills` や各ディレクトリの列挙、項目の取得、`SKILL.md` の存在確認）は、実際の不在（存在しない、またはディレクトリでない）を除き、対象のパスと原因を伴ってビルドを失敗させる。git が使えない場合に追跡外のスキルも同じ基準で検証するのは意図した挙動である。追跡の有無を区別できないためである。検証の規則は `crates/gwt-skills/src/validate.rs` を共有し、複製しない。

### 着手前の下調べ（2026-12-21、Issue #8840）

- **FR-231**: `gwt-execute` の 3 モードに共通する `references/modes.md` の「Behavior-preserving branch」節の手順 1 と手順 5 に適用する。手順 1 では、引き継ぎや初めて扱う領域などで FR-219 の回答に根拠が必要なとき、既存の調査結果や `gwt-search` によるプロジェクトのセマンティック検索を出発点として活用することを推奨する。この手順では検索の実行や実行有無の記録を義務付けず、検索・追跡の実施を完了条件にしない。「約束なし」の場合も同じとする。目的・入口・生成元・確認方法など、足りない情報の候補を関連するコード、文書、Issue 等から絞る。対象版と要所を確認して根拠が揃えば、再検索や追加の経路追跡は不要とする。検索順位だけで呼び出し順や編集の可否を判断しない。検索対象外、索引の未準備・古さ、検索失敗や上位候補にないことを不在の根拠にせず、必要な正本は直接読む。

  判断に必要な経路にまだ不明点があれば、受け入れの成否を分ける操作を 1 つ選び、入口から判断箇所を経て観測できる出力・副作用までのうち、裏付けのない区間だけを読み取りでたどることを推奨する。変更行数で区切らず、候補が同等なら誤ったときに元に戻しにくい操作を優先する。手順 5 では手順 1 の記録を再利用し、追跡の有無にかかわらず FR-223 の対象である変更した既存経路すべての出力・エラー・副作用を照合する。

- **FR-232**: 下調べでは、経路上の生成物の正本と手編集の制約を確認し、関連する README・仕様と実装を照らし合わせる。外部プロセス・ファイルシステム・ネットワークとの境界では、権限内で安全かつ低コストに読める実出力があれば確認し、書き込みや外部送信を伴う追試は後の検証に回す。検索候補の一覧を転記せず、対象版、主要なパスと関数、必要な起動・テスト方法、編集上の制約、差異を既存の着手回答・引き継ぎ（standalone では既存のタスク記録）に数行で残す。予想と実測、コードの未読と変更前の未観測を区別し、裏付けのない部分は着手回答と見直しで「未確認」と明記する。読んだだけで振る舞いを維持できたとはしない。別の台帳やメモファイルは作らない。

  下調べ中は編集せず、実装に合わせて仕様を自動で書き換えない。正本と意図が明確な担当範囲内の差異は通常の変更と検証で扱う。正本間の不一致が受け入れに影響する場合は、その判断だけを保留し担当 Issue で解決する。範囲外の独立した問題は既存 Issue を探し、追跡が必要で未登録の場合だけ権限に従って起票する。

## 受け入れ基準

- **AC-001**: エージェントの起動・再開後、選択された配布先に必要な埋め込みスキルファイルが対象 Worktree に存在する。（原典 SC-001）
- **AC-002**: build.rs が不正な YAML フロントマターの SKILL.md を拒否する。（原典 SC-002）
- **AC-003**: Git が解決した exclude path が gwt 管理マーカーを含む。（原典 SC-003）
- **AC-004**: managed block marker が不正な場合、gwt はエラーを返し既存ファイルを変更しない。（原典 SC-003a）
- **AC-005**: `.claude/settings.local.json` と `.codex/hooks.json` が gwt 管理ランタイム hook で具現化される。（原典 SC-004）
- **AC-006**: すべての SKILL.md description が三人称表記を使用する。（原典 SC-005）
- **AC-007**: すべての SKILL.md 本文が 500 行未満に収まる。（原典 SC-006）
- **AC-008**: 既存 `.codex/hooks.json` の再生成がユーザー hook を保持する。（原典 SC-007）
- **AC-009**: `.codex/hooks.json` を `.gitignore` や `info/exclude` に自動追加しない。（原典 SC-008）
- **AC-010**: 管理 hook に Node ベースの転送コマンドが含まれない。（原典 SC-009）
- **AC-011**: Codex 起動に `--enable codex_hooks` が含まれる。（原典 SC-010）（廃止、2026-12-27 に明記：Codex の起動に `codex_hooks` の指定は付けず、フックは Codex の既定の動きで実行する。specs/core/runtime-daemon.md FR-035）
- **AC-012**: レガシー hook がNode 非依存形式へ正規化される。（原典 SC-011）
- **AC-013**: `gwt-discussion` が DDD ドメインモデル付きの SPEC を作成または更新する。（原典 SC-012）
- **AC-014**: `gwt-build-spec` がスタンドアロンモードで TDD を実行する。（原典 SC-013）（一部置き換え、2026-12-27 に明記：入口は `gwt-build-spec` ではなく `gwt-execute` の standalone とするが、仕様が無くてもテストを先に書いて進めることは有効。specs/core/work-item-model-unification.md FR-001・FR-011）
- **AC-015**: 公開 task entry point がスタンドアロンで呼び出し可能である。（原典 SC-014）
- **AC-016**: 公開 bundle に `gwt-register-issue` / `gwt-fix-issue` の command + skill が揃う。（原典 SC-014a）（一部置き換え、2026-12-27 に明記：`gwt-fix-issue` は `gwt-execute` にまとめて無くしたが、`gwt-register-issue` の command と skill を揃えることは有効。specs/core/work-item-model-unification.md FR-001・FR-011）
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
- **AC-037**: runtime daemon 移行中も skills、managed hooks、Docker bootstrap の outward-facing binary path が `gwt` に統一される。（原典 SC-023）（廃止、2026-12-27 に明記：skills とフックが呼ぶ実行ファイルは `gwtd` とし、`GWT_BIN_PATH` の指す物を先に使い、無ければ導入済みの物と `PATH` の `gwtd` を使う。FR-HBIN-001・FR-HBIN-003・FR-033l）
- **AC-038**: `SPEC-1935` と `SPEC-2077` の間で managed hooks / skills / Docker alignment の責務分界が明確である。（原典 SC-024）
- **AC-039**: `board-reminder` hook が意図境界 3 点（`SessionStart` / `UserPromptSubmit` / `Stop`）にのみ登録され、`PreToolUse` / `PostToolUse` には登録されない。（原典 SC-025）
- **AC-040**: `board-reminder` hook は Claude Code / Codex の両方で `additionalContext` による prompt injection が動作する。（原典 SC-026）
- **AC-041**: 既存の `runtime-state` / `forward` / `coordination-event` / `workflow-policy` hook と `board-reminder` が同一 event 内で重複・順序衝突せずに dispatch される。（原典 SC-027）
- **AC-042**: Claude Code の `Stop` では `additionalContext` による agent context injection は不可能であり、`systemMessage` の user 向け警告で reminder を代替する。`SessionStart` / `UserPromptSubmit` の context injection は変更なし。Codex 側は従来どおり `additionalContext` envelope で Stop reminder を emit できる場合があるが、バイナリ側は一律 `systemMessage` に切り替える（両 harness で schema-safe な最小公約数）。（原典 SC-026 の緩和）
- **AC-043**: AGENTS.md の managed skills block 内に列挙された各 skill name は `gwt-*` prefix を持ち、対応する `.claude/commands/<name>.md` が bundle されている。（原典 SC-028）（廃止済み、2026-12-25 に明記：AGENTS.md へ管理ブロックを書くことをやめた（オーナー裁定 2026-12-08）。スキルの一覧は生成するスキルの側に持つ。後継は skills/hook-registration-ownership FR-036。削除せず明記して残す）
- **AC-044**: `.claude/skills/` 配下の非 `gwt-*` skill は managed block に列挙されず、`.claude/skills/<name>/SKILL.md` と `.codex/skills/<name>/SKILL.md` の bundle のみが残る。（原典 SC-029）（2026-12-25 補足：管理ブロックは廃止したため、前半は意味を持たない。同梱の部分は有効。skills/hook-registration-ownership FR-036）
- **AC-045**: `HookOutput::StopBlock { reason }` envelope は Claude Code / Codex の Stop hook で `{"decision":"block","reason":"<reason>"}` + exit 0 として agent を継続させ、既存 `HookSpecificAdditionalContext` / `SystemMessage` / `PreToolUsePermission` と独立に evaluate される。（原典 SC-030）
- **AC-046**: 3 つの skill-stop-check handler (`skill-discussion-stop-check` / `skill-plan-spec-stop-check` / `skill-build-spec-stop-check`) は、stdin の `stop_hook_active:true`・`session_id` mismatch・state file parse 失敗をいずれも fail-open（Silent）で扱い、Stop を不意に block しない。（原典 SC-031）
- **AC-047**: `.claude/settings.local.json` / `.codex/hooks.json` の managed Stop チェーンに 3 handler が既存 `runtime-state` / `forward` / `coordination-event` / `board-reminder` の後段として登録され、ユーザー定義 Stop hook と共存する（FR-012 準拠）。短期 skill（`gwt-register-issue` / `gwt-fix-issue` / `gwt-issue-search` / `gwt-search`）用の handler は登録されない。（原典 SC-032）
- **AC-048**: LLM 向け exit CLI（`gwt discuss resolve|park|reject|clear-next-question`、`gwt plan start|phase|complete|abort`、`gwt build start|phase|complete|abort`）が `.gwt/discussion.md` および `.gwt/skill-state/*.json` を idempotent に書き換え、直後の Stop で対応する handler が Silent を返す。（原典 SC-033）
- **AC-049**: Given an agent loads `gwt-agent`, when it follows Discover or Read mode, then the documented command runs through `gwtd pane ...` and succeeds in a gwt-launched pane without requiring an external `pane` binary.（原典 SC-034）
- **AC-050**: Given `gwtd --help pane` is requested, then it documents `list`, `read`, `close`, and `stop` operations.（原典 SC-035）
- **AC-051**: Given a live gwt GUI session has active agent panes, when `gwtd pane list` and `gwtd pane read <id> --lines <n>` are run from an agent environment, then they return the active pane list and recent pane output through the existing WebSocket protocol.（原典 SC-036）
- **AC-052**: Given a distributed `gwt-agent` skill asset is validated, then it contains `GWT_BIN_PATH` and `gwtd pane` guidance and contains no bare backticked `pane list`, `pane read`, or `pane close` contract.（原典 SC-037）
- **AC-053**: Given Launch Agent starts Codex, when managed assets are refreshed, then `.codex/skills/gwt-*` and `.codex/hooks.json` are created while `.claude/skills`, `.claude/settings.local.json`, and `.gwt/hermes` are not created.（原典 SC-038）
- **AC-054**: Given Launch Agent starts Hermes, when managed assets are refreshed, then `.gwt/hermes/config.yaml`, `.gwt/hermes/agent-hooks/`, and `.gwt/hermes/skills/gwt-*` are created while `.claude` and `.codex` managed surfaces are not created.（原典 SC-039）（2026-12-25 のオーナー決定により、OpenCode、OpenClaw、Hermes Agent は対応ツールではない。前に書き出した物は残し、新しくは書き出さない。後継は specs/core/tools-and-accounts.md の FR-055）
- **AC-055**: Given hook front door self-heal runs in a worktree with existing managed provider assets, when it refreshes, then only those existing provider surfaces are updated and no new provider surface is introduced.（原典 SC-040）
- **AC-056**: Given `.git/info/exclude` contains an old broad gwt managed block, when scoped refresh runs, then the block is replaced with scoped provider patterns and user entries remain intact.（原典 SC-041）
- **AC-057**: Given a launched agent with current managed hooks, when Agent/Work renders, then it shows hook health `ready` with last event/time and pending discussion/goal absence or presence.（原典 SC-HUX2-001）
- **AC-058**: Given `.codex/hooks.json` or `.claude/settings.local.json` is missing or stale for an existing managed worktree, when SessionStart/front-door refresh runs, then gwt rewrites only managed entries and the health strip records `self-healed`.（原典 SC-HUX2-002）
- **AC-059**: Given hooks point to a stale installed or temporary `gwtd` while the current launch has `GWT_BIN_PATH` or `GWT_HOOK_BIN`, when hook doctor/audit runs, then it reports binary skew and a safe regeneration path without claiming existing sessions were already upgraded.（原典 SC-HUX2-003）
- **AC-060**: Given Codex linked-worktree discovery or trust is mismatched, when the hook doctor audits, then it reports effective discovery mode, expected hook path(s), trust entries, and exact missing/modified events without trusting user-modified hooks as managed state.（原典 SC-HUX2-004）
- **AC-061**: Given no owner Issue/SPEC is linked and the agent tries mutating implementation work, when `workflow-policy` evaluates the tool call, then it blocks with owner-required guidance; read-only `rg`, `git status`, `git config --list`, `git remote -v`, `issue.spec.section`, and search operations remain allowed.（原典 SC-HUX2-005）（一部置き換え、2026-12-27 に明記：担当の Issue や SPEC が無いことを理由に変更の操作を止めないが、読み取りだけの操作を通すことは有効。FR-031d・FR-031e・FR-HUX2-007（#3245））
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
- **AC-073**: Before and after queued bootstrap work drains, unused worktrees including the GUI startup directory have zero hook audits, Git plans, generation calls or marker changes. Health views remain read-only within the existing detection scope, including Git-only Inactive cases. Ordinary preparation does not stamp SelfHealed.（原典 SC-HBIN-006）
- **AC-074**: Doctor/materialization parity tests prove identical fallback selection and user-content preservation.（原典 SC-HBIN-007）
- **AC-075**: Given 同一 project の live pane が terminal snapshot mutex を保持している、When `pane.list` を実行する、Then mutex 解放を待たずに project-scoped window 一覧が client deadline 内へ返る。（原典 SC-PANE-001）
- **AC-076**: Given 複数 project の window が同一 backend に存在する、When capability-authenticated agent が `pane.list` を実行する、Then agent の project に属する window だけが返る。（原典 SC-PANE-002）
- **AC-077**: Given backend が一覧 response を返さない、When client deadline を超える、Then error は WebSocket handshake 後の `pane list` response wait で timeout したことを示す。（原典 SC-PANE-003）
- **AC-078**: Given a legacy managed-hook fixture whose fallback is under a Windows 8.3 TEMP path, when the fixture is read, then it is valid JSON and health reports a missing runtime guard before repair.（原典 SC-WHOOK-001）
- **AC-079**: Given launch preparation regenerates the fixture on POSIX or Windows, when health is read again, then the runtime-guard issue is gone, only the intentionally missing binary may remain, and a second preparation is byte-identical.（原典 SC-WHOOK-002）
- **AC-080**: Given a pull request touches either contract, when CI runs on Windows, then strict Clippy detects Windows-only lint and the focused launch preparation test passes without depending on ambient TEMP spelling.（原典 SC-WHOOK-003）
- **AC-081**: Given Windows full-suite failures outside managed-hook self-heal, when Issue #3534 is delivered, then those failures remain owned by Issue #3453 and do not weaken or disable the new focused gates.（原典 SC-WHOOK-004）
- **AC-082**: Given a managed Host Session whose runtime evidence belongs to the effective GWT home, when any `pane.*` command resolves its endpoint, then the existing authenticated endpoint is used and the server returns only the principal-scoped panes.（原典 SC-PANE-004 (matching Host HOME)）
- **AC-083**: Given an explicit isolated `HOME` and inherited production endpoint, token, and launch runtime evidence, when `pane.list` or `pane.read` runs, then it returns a deterministic scope-mismatch error before opening a WebSocket.（原典 SC-PANE-005 (isolated HOME rejects inherited production endpoint)）
- **AC-084**: Given the same foreign-HOME authority, when `pane.close`, `pane.stop`, or `pane.send` runs, then it returns the scope-mismatch error and performs no GUI mutation.（原典 SC-PANE-006 (destructive mismatch is fail-closed)）
- **AC-085**: Given an explicit `HOME` override on macOS, when pane scope is resolved, then the expected sessions directory is derived from that override rather than the account home returned by `dirs::home_dir`.（原典 SC-PANE-007 (macOS HOME override)）
- **AC-086**: Given a managed container Session using a reserved Docker/Podman bridge endpoint, when `pane.*` runs, then the existing server-side capability principal remains authoritative and the Host runtime path is not rejected merely because the container HOME differs.（原典 SC-PANE-008 (container compatibility)）
- **AC-087**: An event-synchronized regression reproduces the existing writer interference before the repair and passes afterwards; an ambient pin installed by another thread survives materialization guard teardown.（原典 AC-3839-H1）
- **AC-088**: Existing managed-assets and hook-health contracts inspect actual generated provider artifacts and confirm unchanged fallback and trust behavior. The launch preparation regression passes in the ordinary threaded full-bin run.（原典 AC-3839-H2）
- **AC-089**: Preserve resolver ten-run normal and instrumented evidence and complete the Issue's accepted Cargo/nextest/coverage/lint verification without a target-induced failure.（原典 AC-3839-H3）
- **AC-090**: Linked worktree and main-root generated identities and registered hashes survive subsequent ordinary materialization without repair or re-registration.（原典 AC-5270-4）
- **AC-091**: Enumerate shared-root writers and prove browser-check selects the same default through the canonical resolver, including fail-closed resolver failure.（原典 AC-5270-5）
- **AC-092**: Existing user-hook non-registration and both-discovery audit regressions continue to pass; diagnostics retain command/hash/recovery and writer/fallback provenance.（原典 AC-5270-6）
- **AC-093**: Shared-root managed Codex hooks use portable `gwtd` regardless of writer GWT_HOOK_BIN and HOME. Worktree-local overrides retain their existing contract.（原典 AC-R1-5270）
- **AC-094**: Shared managed-asset writes use one repository-common lock independent of HOME, while worktree-local materialization remains independent.（原典 AC-R2-5270）
- **AC-095**: An update, GUI restart without hook writes, and new-window materialization sequence preserves registered command hashes without trusting user hooks.（原典 AC-R3-5270）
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

- **AC-108**: 設定の「This project」で、タイミングを選んで利用者のスクリプトを登録でき、登録したスクリプトが一覧に現れる（検証方法：画面のテスト）（#7007 項目210）。
- **AC-925**: 切にしたスクリプトは動かず、一覧に残り、入に戻すと動く。ツールを使う前と後を選べる。前の版が保存した登録は、入として読む。（検証方法：単体テスト、Rust unit）（FR-236）

### 2026-05-04 Update: project-local AGENTS.md and managed gwt guidance

- **SC-033h**: Given an agent is running in a non-gwt project through gwt, when the user prompt reminder is injected, then it explains that the project-local `AGENTS.md` remains authoritative for that project and gwt only adds managed coordination guidance.
- **SC-033i**: Given an agent needs to begin work, when it reads managed guidance, then it can start from the current launched workspace without needing to decide or create a branch/worktree itself.
- **SC-033j**: Given an agent is developing gwt itself, when it reads the gwt repository `AGENTS.md`, then the file identifies itself as gwt-repository-local guidance and does not require a new Worktree after creating a new SPEC.

### 原典の受け入れシナリオ・成功基準のうち ID の無いもの（転記時付番）

原典（Issue #1935 の spec コメント 6623555470 / 6623555809）で番号だけ、または ID なしで書かれている受け入れシナリオ・成功基準・受け入れの箇条を、原典の文面のまま 1 行ずつ収録する。行末に原典の節と番号を示す。チェック欄は原典に無い。

US-1: エージェントの起動・再開時に埋め込みスキルを Worktree へ整合させる の受け入れシナリオ：

- **AC-109**: Given gwt からエージェントが起動された、When 起動が完了する、Then `.claude/skills/`、`.claude/commands/`、`.codex/skills/` がバンドルされたスキルファイルとともに対象 Worktree に書き出される。（原典 US-1 受け入れシナリオ 1）
- **AC-110**: Given 対象 Worktree に既に古い未追跡の gwt 管理スキルファイルがある、When エージェントが起動される、Then それらの生成済みファイルは最新のバンドル版で上書きされる。（原典 US-1 受け入れシナリオ 2）
- **AC-111**: Given 対象 Worktree が `.claude/*` または `.codex/*` の gwt アセットパスを Git で追跡している、When refresh が走る、Then 配布は既存の追跡対象ファイルを保持しつつ、削除済みの tracked managed asset は最新の bundle で復旧し、未追跡の生成対象を書き出す。（原典 US-1 受け入れシナリオ 3）
- **AC-112**: Given 複数の登録済み worktree がある、When A だけを使う、Then 起動準備は A とその共有先だけを整備し、B 固有の設定は B を使うまで変更しない。新規シェルでは Git 転送の実行可否で判定する。hook 発火、明示修復、clone・移行時の main 保護、利用者単位の推奨設定は維持する。〔#8653、原典 US-1 受け入れシナリオ 4〕
- **AC-113**: Given refresh が完了する、When pristine な Git Worktree、未追跡の Worktree、またはレガシーな gwt 管理ランタイム hook / 分割された Bash blocker をまだ持っている追跡対象 Worktree に対して確認する、Then `.claude/settings.local.json` と `.codex/hooks.json` が gwt 管理ランタイム hook で生成または移行される。既存のユーザー定義 hook は保持され、置換されるのは gwt 管理エントリのみとなる。（原典 US-1 受け入れシナリオ 5）
- **AC-114**: Given refresh が完了する、When Git が `git rev-parse --git-path info/exclude` で解決した exclude path を確認する、Then gwt 管理アセットパス（`.claude/skills/gwt-*`、`.claude/commands/gwt-*`、`.codex/skills/gwt-*`、`.claude/settings.local.json`）が除外される。`.codex/hooks.json` は repo 利用者が version 管理可否を決める所有ファイルとして扱うため、自動では除外しない。linked worktree では worktree の `.git` ファイルをディレクトリ扱いせず、shared Git dir 側の exclude が更新される。旧 `hooks/scripts/gwt-*` 残骸が存在する場合は除外対象ではなく削除対象として扱われる。（原典 US-1 受け入れシナリオ 6）
- **AC-115**: Given `# gwt-managed-begin` / `# gwt-managed-end` marker が壊れている、When refresh が走る、Then gwt は `.git/info/exclude` を best-effort で書き換えず、エラーを返して既存ファイルを変更しない。（原典 US-1 受け入れシナリオ 7）
- **AC-116**: Given gwt バイナリがビルドされる、When build.rs が実行される、Then すべての SKILL.md ファイルが YAML フロントマターの構文エラーについて検証され、いずれかの SKILL.md に不正な YAML があればビルドは明確なエラーで失敗する。（原典 US-1 受け入れシナリオ 8）
- **AC-117**: Given すべてのスキルがバンドルされている、When バイナリが起動する、Then スキル定義の読み込みにランタイムでのファイル I/O は不要となる。スキルは `include_dir` 経由でバイナリに埋め込まれる。（原典 US-1 受け入れシナリオ 9）
- **AC-118**: Given `.claude/skills/` 配下に `gwt-*` prefix でないスキル（例: `tui-design`）が存在する、When AGENTS.md の `<!-- BEGIN gwt managed skills --> ... <!-- END gwt managed skills -->` ブロックを確認する、Then そのスキルは managed catalog に列挙されず、Skill tool の trigger 経由でのみ呼び出されるローカルスキルとして扱われる。bundle 対象としては `.claude/skills/<name>/SKILL.md` と `.codex/skills/<name>/SKILL.md` がそのまま残る。（原典 US-1 受け入れシナリオ 10）（廃止済み、2026-12-25 に明記：AGENTS.md へ管理ブロックを書くことをやめた（オーナー裁定 2026-12-08）。スキルの一覧は生成するスキルの側に持つ。後継は skills/hook-registration-ownership FR-036。削除せず明記して残す）

US-2: ユーザー hook を保持しつつ管理対象 Claude/Codex hook 設定を生成する の受け入れシナリオ：

- **AC-119**: Given `.claude/settings.local.json` または既存の `.codex/hooks.json` がユーザー定義 hook を含んでいる、When gwt が管理対象ランタイム hook を更新する、Then ユーザー hook は保持される。（原典 US-2 受け入れシナリオ 1）
- **AC-120**: Given 以前の設定が古い gwt 管理ランタイム hook を含んでいる、When gwt がファイルを再生成する、Then 置換されるのは gwt 管理ランタイムエントリのみとなる。（原典 US-2 受け入れシナリオ 2）
- **AC-121**: Given Codex ランタイム hook が生成または更新される、When ファイルが書き出される、Then `runtime-state` hook コマンドは Node ベースの転送機構を介さずに `GWT_SESSION_RUNTIME_PATH` を直接更新し、`SessionStart` / `Stop` では必要に応じて `coordination-event` が Shared Board へ意味のある lifecycle summary を append できる。（原典 US-2 受け入れシナリオ 3）
- **AC-122**: Given `.codex/hooks.json` が対象 Worktree に既に存在する、When gwt が対象 repo/worktree を refresh する、Then tracked/untracked を問わず gwt 管理ランタイムエントリのみが現行の Node 非依存かつ統合済み Bash blocker 形式へマージ更新され、ユーザー hook と無関係な top-level 設定は保持される。（原典 US-2 受け入れシナリオ 4）
- **AC-123**: Given `.codex/hooks.json` の version 管理方針が repo ごとに異なる、When gwt が対象 repo/worktree を refresh する、Then gwt はそのファイルを `.gitignore` や `info/exclude` に自動追加せず、利用者が選んだ tracking 状態を尊重する。（原典 US-2 受け入れシナリオ 5）
- **AC-124**: Given gwt が Codex エージェントセッションを起動する、When 起動コマンドが構築される、Then `hooks.json` を実際に実行するために Codex は `codex_hooks` 機能を有効にして起動される。（原典 US-2 受け入れシナリオ 6）（廃止、2026-12-27 に明記：Codex の起動に `codex_hooks` の指定は付けず、`hooks.json` は Codex の既定の動きで実行する。specs/core/runtime-daemon.md FR-035）
- **AC-125**: Given 対話型 Codex が最初のプロンプト前に `SessionStart` を発行しない、When gwt がそのセッションを正常に起動した場合、Then 下流の起動コードは最初の実 hook イベントが上書きするまで `Running` ランタイムサイドカーをブートストラップしてよい。（原典 US-2 受け入れシナリオ 7）

US-3: 方法論ベースのスキル統合 の受け入れシナリオ：

- **AC-126**: Given 機能を設計したい、When `gwt-discussion` を呼び出す、Then 調査ファーストの議論から DDD ベースの取り込み、ドメイン発見、SPEC 登録、明確化までを単一のフローで実行できる。（原典 US-3 受け入れシナリオ 1）
- **AC-127**: Given 明確化済みの spec.md がある、When `gwt-plan-spec` を呼び出す、Then SDD アーキテクチャ、plan.md、tasks.md が生成され、品質ゲートが実行される。（原典 US-3 受け入れシナリオ 2）
- **AC-128**: Given コードを実装したい、When SPEC なしで `gwt-build-spec` を呼び出す、Then スタンドアロンモードで TDD Red-Green-Refactor が実行される。（原典 US-3 受け入れシナリオ 3）（一部置き換え、2026-12-27 に明記：呼び出すのは `gwt-build-spec` ではなく `gwt-execute` とするが、SPEC なしでも standalone でテストを先に書いて進めることは有効。specs/core/work-item-model-unification.md FR-001・FR-011）
- **AC-129**: Given コード品質を改善したい、When `gwt-arch-review` を呼び出す、Then 優先順位付けされたアーキテクチャ改善レポートが生成される。（原典 US-3 受け入れシナリオ 4）
- **AC-130**: Given 新しい 9 個のスキルのいずれかを呼び出した、When スタンドアロンで実行する、Then 他のスキルを依存として要求せずに動作する。（原典 US-3 受け入れシナリオ 5）（一部置き換え、2026-12-27 に明記：`gwt-build-spec` と `gwt-fix-issue` は `gwt-execute` にまとめたので 9 個という数と名前は変わったが、どのスキルも単独で動くことは有効。specs/core/work-item-model-unification.md FR-001・FR-011）
- **AC-131**: Given design-plan-build-review チェーン、When 各スキルが完了する、Then フィードバックループにおける次のスキルを提案する。（原典 US-3 受け入れシナリオ 6）
- **AC-132**: Given ラフなアイデア、既存設計への違和感、または実装途中の依存整理が必要、When `gwt-discussion` を呼び出す、Then 調査ファーストで依存分析を含む議論が開始される。（原典 US-3 受け入れシナリオ 7）
- **AC-133**: Given 実装中に SPEC と実装の不一致や未文書化の依存チェーンが発見された、When `gwt-build-spec` が停止し `gwt-discussion` へ誘導する、Then 必要な `spec` / `plan` 更新を経て build へ戻れる。（原典 US-3 受け入れシナリオ 8）
- **AC-134**: Given `gwt-discussion` がユーザー入力を必要とし実行ランタイムに選択式の質問UIがある、When 質問を出す、Then 平文メッセージではなくその質問UIを使って 1 回に 1 問だけ尋ね、2〜3 個の排他的選択肢と推奨案を提示する。（原典 US-3 受け入れシナリオ 9）
- **AC-135**: Given ユーザーが 1 つの質問に回答したが高影響の未解決論点が残っている、When `gwt-discussion` が次のステップへ進む、Then `Discussion TODO` を再優先付けし、終了せずに次の最重要質問を続ける。（原典 US-3 受け入れシナリオ 10）
- **AC-136**: Given `gwt-discussion` が既存 owner SPEC または plan を特定した、When 議論が終了する、Then `Action Delta` と `Action Bundle` を含む要約が出力され、owner artifact が一括更新される。（原典 US-3 受け入れシナリオ 11）
- **AC-137**: Given `gwt-discussion` / `gwt-plan-spec` / `gwt-build-spec` が user-facing なタイトル、アーティファクト本文、レポート、要約を生成する、When 実行される、Then それらは固定英語ではなく実行時のユーザー言語で生成される。（原典 US-3 受け入れシナリオ 12）
- **AC-138**: Given `gwt-discussion` が `.gwt/discussion.md` に `[active]` proposal と `Next Question` を残し管理対象 hook が runtime sidecar を更新する、When エージェントセッションが `WaitingInput` に入る、Then TUI は `SessionStart` を優先し、必要なら `UserPromptSubmit` → `Stop` fallback で resume prompt を表示する。（原典 US-3 受け入れシナリオ 13）
- **AC-139**: Given resume prompt で `Resume discussion` / `Park proposal` / `Dismiss for now` のいずれかを選ぶ、When `Resume discussion` を選ぶ、Then `gwt-discussion` 再開 prompt を現在の agent session へ投入する。When `Park proposal` を選ぶ、Then `.gwt/discussion.md` の該当 proposal を `[active]` から `[parked]` へ更新する。When `Dismiss for now` を選ぶ、Then current session のみ再表示を抑制する。（原典 US-3 受け入れシナリオ 14）
- **AC-140**: Given 粗い要望やバグ報告だけがあり Issue 番号が未確定、When `gwt-register-issue` を呼び出す、Then Issue と既存 SPEC に対して少なくとも 2 パターンの semantic duplicate search を実行し、`ISSUE` / `NEW-SPEC` / `EXISTING` の registration decision を返してから次の作成処理へ進む。（原典 US-3 受け入れシナリオ 15）
- **AC-141**: Given 明確な owner SPEC が存在し、要求された振る舞い自体は既にその SPEC で定義済みだが実装だけが欠けている、When `gwt-register-issue` を呼び出す、Then registration decision には `Spec Status: IMPLEMENTATION-GAP` が含まれ、plain Issue を作成する場合は `## Related SPECs` に owner SPEC 参照を含めた bug-class intake として進む。（原典 US-3 受け入れシナリオ 16）
- **AC-142**: Given 明確な owner SPEC が存在するが、必要な振る舞いが未定義または定義同士が衝突している、When `gwt-register-issue` を呼び出す、Then registration decision には `Spec Status: SPEC-GAP` または `SPEC-AMBIGUOUS` が含まれ、plain Issue は作成せず owner SPEC の更新/明確化フローへ戻る。（原典 US-3 受け入れシナリオ 17）
- **AC-143**: Given `.claude/commands/gwt-register-issue.md` または `.claude/commands/gwt-fix-issue.md` が公開 bundle に含まれる、When asset contract test または distribution verification を実行する、Then 対応する `.claude/skills/.../SKILL.md` と `.codex/skills/.../SKILL.md` の実体が要求され、いずれかが欠けていれば validation は失敗する。（原典 US-3 受け入れシナリオ 18）（一部置き換え、2026-12-27 に明記：`gwt-fix-issue` は `gwt-execute` にまとめて無くしたが、配る command に対応する skill が Claude と Codex の両方に無ければ検証が失敗することは有効。specs/core/work-item-model-unification.md FR-001・FR-011）

US-4: 設計フェーズへの DDD 統合 の受け入れシナリオ：

- **AC-144**: Given 粗い機能リクエストや実装ギャップがある、When `gwt-discussion` が DDD ドメイン発見を実行する、Then Bounded Context を識別し、エンティティをマッピングし、Ubiquitous Language を定義する。（原典 US-4 受け入れシナリオ 1）
- **AC-145**: Given 提案された SPEC スコープが複数の Bounded Context にまたがっている、When 粒度ゲートが実行される、Then SPEC の分割を推奨する。（原典 US-4 受け入れシナリオ 2）

US-5: アーキテクチャフィードバックループ の受け入れシナリオ：

- **AC-146**: Given 任意のリポジトリ、When `gwt-arch-review` を呼び出す、Then ドメイン境界、モジュール深度、テスト容易性、エージェント親和性を分析する。（原典 US-5 受け入れシナリオ 1）
- **AC-147**: Given レビューレポート、When 改善点が特定される、Then `gwt-discussion` 経由で改善 SPEC の作成または更新を提案する。（原典 US-5 受け入れシナリオ 2）

US-6: Skill-aware autonomous Stop-block の受け入れシナリオ：

- **AC-148**: Given `.gwt/discussion.md` に `[active]` proposal と非空 `Next Question` がある、When Stop event が発生し `stop_hook_active:false`、Then `skill-discussion-stop-check` が `{"decision":"block","reason":"Discussion is still [active]..."}` を stdout に吐き exit 0 で返し、LLM が同 session で継続実行する。（原典 US-6 受け入れシナリオ 1）
- **AC-149**: Given 同じ state で `stop_hook_active:true`、When Stop event が発生、Then handler は何も出力せず exit 0（ビルトイン暴走ガードを尊重）。（原典 US-6 受け入れシナリオ 2）
- **AC-150**: Given `.gwt/discussion.md` が存在しない、When Stop、Then handler は Silent。（原典 US-6 受け入れシナリオ 3）
- **AC-151**: Given LLM が `gwt discuss resolve --proposal A` を実行した後、When Stop、Then proposal が `[chosen]` に遷移しているため handler は Silent。（原典 US-6 受け入れシナリオ 4）
- **AC-152**: Given `.gwt/skill-state/plan-spec.json` が `{active:true, owner_spec:1935, session_id: <current>}`、When Stop で `stop_hook_active:false`、Then `skill-plan-spec-stop-check` が `StopBlock` を返し LLM が継続する。（原典 US-6 受け入れシナリオ 5）
- **AC-153**: Given LLM が `gwt plan complete --spec 1935` を実行、When Stop、Then state が `active:false` になり handler は Silent。（原典 US-6 受け入れシナリオ 6）
- **AC-154**: Given state の `session_id` が現在 session と異なる、When Stop、Then handler は Silent（他 session の skill 進行には介入しない）。（原典 US-6 受け入れシナリオ 7）
- **AC-155**: Given `.gwt/skill-state/build-spec.json` が `{active:true, phase:"red-green-refactor"}`、When Stop で `stop_hook_active:false`、Then `skill-build-spec-stop-check` が `StopBlock` を返し reason に phase を含める。（原典 US-6 受け入れシナリオ 8）
- **AC-156**: Given LLM が `gwt build complete --spec 1935` を実行、When Stop、Then handler は Silent。（原典 US-6 受け入れシナリオ 9）
- **AC-157**: Given `gwt-register-issue` / `gwt-fix-issue` / `gwt-issue-search` / `gwt-search` で作業中、When Stop、Then いずれの skill-stop-check も Silent（これらは Stop-block 対象外）。（原典 US-6 受け入れシナリオ 10）
- **AC-158**: Given `HookOutput::StopBlock { reason }`、When serialize_to が呼ばれる、Then `{"decision":"block","reason":"<reason>"}\n` が stdout に書き出され exit code は 0。（原典 US-6 受け入れシナリオ 11）
- **AC-159**: Given `.claude/settings.local.json` / `.codex/hooks.json` を再生成する、When settings builder が走る、Then Stop チェーンに `skill-discussion-stop-check` / `skill-plan-spec-stop-check` / `skill-build-spec-stop-check` が既存 hook の後に追加され、ユーザー hook と共存する。（原典 US-6 受け入れシナリオ 12）
- **AC-160**: Given state file (`.gwt/discussion.md` / `.gwt/skill-state/*.json`) のパースに失敗する、When Stop、Then handler は Silent（fail-open）とし、Stop を不意に block しない。（原典 US-6 受け入れシナリオ 13）

US-7: Coordination Guidance Generator（2026-05-13 Update）の受け入れシナリオ：

- **AC-161**: Given gwt が materialize する worktree、When `materialize_managed_gwt_assets_for_targets` が ClaudeCode target で実行される、Then `<worktree>/.claude/skills/gwt-coordination/SKILL.md` が生成される。（原典 US-7 受け入れシナリオ 1）
- **AC-162**: Given gwt が materialize する worktree、When orchestrator が Codex target で実行される、Then `<worktree>/.codex/skills/gwt-coordination/SKILL.md` が生成される。（原典 US-7 受け入れシナリオ 2）
- **AC-163**: Given orchestrator が Codex target のみで実行される、When materialization が完了する、Then `.claude/skills/gwt-coordination/SKILL.md` は生成されない（per-target 分離）。（原典 US-7 受け入れシナリオ 3）
- **AC-164**: Given coordination guidance writer が同じ worktree で 2 回呼ばれる、When 2 回目の出力を 1 回目と比較する、Then byte-identical (idempotent overwrite)。（原典 US-7 受け入れシナリオ 4）
- **AC-165**: Given target project の CLAUDE.md / AGENTS.md に Board / Workspace の記述が無い、When agent が gwt-managed worktree で起動する、Then `gwt-coordination` skill description ("Use proactively at the start of every conversation in any gwt-managed worktree, regardless of project AGENTS.md / CLAUDE.md content") が agent を proactive invocation に誘導し、SKILL.md 本文の operational rules が context に load される。（原典 US-7 受け入れシナリオ 5）
- **AC-166**: Given canonical body は `crates/gwt-skills/src/coordination_guidance.rs::SKILL_BODY_EN` の 1 箇所にのみ存在し、`SKILL_BODY_JA` は localized translation aid としてのみ保持される、When gwt の AGENTS.md を確認する、Then `### Board 運用 (SPEC-1974)` 節および kind taxonomy / `推論可視化軸` / `ツール単位の報告（"running gcc"等）` 等の operational duplicate phrase は AGENTS.md に存在しない。（原典 US-7 受け入れシナリオ 6）
- **AC-167**: Given AGENTS.md の 適用範囲 節、When 現在の design pointer を確認する、Then 3 つの注入経路 (managed hooks / generated guidance / launch context) が明示され、canonical source `crates/gwt-skills/src/coordination_guidance.rs` と `.claude/skills/gwt-coordination/SKILL.md` / `.codex/skills/gwt-coordination/SKILL.md` への参照を含む。（原典 US-7 受け入れシナリオ 7）

2026-05-13 Update の Acceptance verification：

- **AC-168**: Unit: `crates/gwt-skills/src/coordination_guidance.rs::tests::*` (11 tests) — English canonical rendering, explicit `--broadcast` contract, body phrases, frontmatter shape, managed markers, two-path write, per-target split, idempotent overwrite, project-AGENTS.md-independence assertion.（原典 2026-05-13 Update の Acceptance verification 1、元は ID なし）
- **AC-169**: Integration: `crates/gwt/tests/managed_assets_test.rs::refresh_managed_gwt_assets_materializes_skills_commands_hooks_and_excludes` extended to assert `.claude/skills/gwt-coordination/SKILL.md` and `.codex/skills/gwt-coordination/SKILL.md` exist after a full materialize, and `refresh_managed_assets_for_codex_only_materializes_codex_assets` extended to assert the Codex SKILL.md is created while the Claude one is not.（原典 2026-05-13 Update の Acceptance verification 2、元は ID なし）
- **AC-170**: AGENTS.md guard: `crates/gwt-skills/src/lib.rs::tests::agents_does_not_duplicate_generated_guidance_body` asserts that retired phrases (`### Board 運用 (SPEC-1974)`, `Board は Coordination ドメインの shared chat`, `推論可視化軸`, `ツール単位の報告（"running gcc"等）`) are absent from AGENTS.md and that the canonical pointer references (`.claude/skills/gwt-coordination/SKILL.md`, `.codex/skills/gwt-coordination/SKILL.md`, `crates/gwt-skills/src/coordination_guidance.rs`, `generated guidance`) are present.（原典 2026-05-13 Update の Acceptance verification 3、元は ID なし）

US-8: Keep managed-hook governance independent from worktree lifetime（2026-08-04 Update、Issue #3398）の Acceptance Scenarios：

- **AC-171**: Given any Claude, Codex, OpenCode, OpenClaw, or Hermes managed hook on POSIX or Windows, when its command is generated, then it resolves `GWT_BIN_PATH` first and uses a stable generated fallback only when the runtime override is absent.（原典 US-8 Acceptance Scenarios 1）
- **AC-172**: Given automatic candidates include `target/debug`, `target/release`, a cross-target debug/release directory, or an equivalent Windows path, when the managed-hook fallback is resolved, then those worktree-local build binaries are rejected; an explicit non-empty `GWT_HOOK_BIN` remains an intentional generation pin.（原典 US-8 Acceptance Scenarios 2）
- **AC-173**: Given the selected runtime binary does not exist, when a hook executes, then it fails open and does not return the provider's blocking exit/decision contract; the degraded state remains observable through managed-hook health.（原典 US-8 Acceptance Scenarios 3）
- **AC-174**: Given all supported provider artifacts are materialized, when their generated content is inspected, then no automatically selected fallback contains another worktree's build path.（原典 US-8 Acceptance Scenarios 4）
- **AC-175**: Given a generated runtime selector and a stable expected fallback, when GUI hook health audits it, then the selector is parsed without a false-positive skew; a stale, missing, or worktree-local fallback is shown on the affected Work row.（原典 US-8 Acceptance Scenarios 5）
- **AC-176**: When a selected worktree has contaminated provider artifacts, launch preparation refreshes applicable targets through the stable resolver before spawn. A required write error blocks only that launch and identifies the target. A second use preserves converged files even if an explicitly pinned binary is missing.（原典 US-8 Acceptance Scenarios 6）
- **AC-177**: Given `hook.doctor --repair` and normal materialization run under the same environment, when both regenerate managed hooks, then they write the same stable fallback while preserving user hooks and unrelated settings.（原典 US-8 Acceptance Scenarios 7）

2026-08-11 Addendum — Concurrent hook regeneration safety の Acceptance Scenarios：

- **AC-178**: Given multiple resume launches in one GUI process regenerate the same Codex hook file concurrently, when all writes reach atomic staging and rename, then every regeneration succeeds, the final file is valid managed-hook JSON, and no staging file remains.（原典 2026-08-11 Addendum の Acceptance Scenarios 1）
- **AC-179**: Given a health classification test runs inside an Agent session with GWT_HOOK_BIN set, when the fixture intends to validate missing managed entries with a PATH-resolvable logical fallback, then it explicitly clears the ambient pin and reports NeedsAttention rather than environment-dependent Degraded.（原典 2026-08-11 Addendum の Acceptance Scenarios 2）
- **AC-180**: Given one concurrent writer completes before another, when their staging paths are inspected, then neither writer can remove or rename the other writer’s staging file.（原典 2026-08-11 Addendum の Acceptance Scenarios 3）

2026-08-11 Addendum — Concurrent hook regeneration safety の Success Criteria：

- **AC-181**: The existing managed_hook_health_reports_incomplete_codex_managed_entries test passes with and without ambient GWT_HOOK_BIN.（原典 2026-08-11 Addendum の Success Criteria 1、元は ID なし）
- **AC-182**: A concurrency regression test repeatedly regenerates one Codex hook destination from parallel threads with zero ENOENT failures.（原典 2026-08-11 Addendum の Success Criteria 2、元は ID なし）
- **AC-183**: Application restart and pane resume no longer emit failed to regenerate Codex hook settings: No such file or directory.（原典 2026-08-11 Addendum の Success Criteria 3、元は ID なし）

Phase 29 Addendum — HOME-scoped pane endpoint authority（Issue #3830）の Success Criteria：

- **AC-184**: Focused regression tests demonstrate matching Host acceptance, foreign-HOME rejection, missing/malformed evidence rejection, all command-family coverage, and reserved container bridge compatibility.（原典 Phase 29 Addendum の Success Criteria 1、元は ID なし）
- **AC-185**: Existing pane, launch, and daemon behavior remains green; no GUI surface changes are introduced, so User Verification Result is `n/a`.（原典 Phase 29 Addendum の Success Criteria 2、元は ID なし）

子 Issue の節の箇条（要件と同じ並びの箇条として書かれた受け入れ・シナリオ）：

- **AC-186**: #4172 AC-1〜6 を受け入れ正本とする。2026-09-09 PM裁定によりAC-5はWindowsで観測した同期処理がmacOSにも共通することのコード論証までとし、macOS実機採取は任意の裏付けとする。実機未実施を実測済みとは報告しない。#3808 の起動フェーズ計測は別 owner として変更しない。（原典 2026-09-09 Addendum: 入力遅延の診断 の箇条、元は ID なし）
- **AC-187**: Acceptance owner: #4195 AC-1 through AC-5. Fresh HOME/credential setup and GUI rendering remain unchanged.（原典 Issue #4195 の節の箇条、元は ID なし）
- **AC-188**: Acceptance: #4125 AC-1 through AC-3 are the owner checklist. Both distributed gwt-execute assets document the accepted params; existing CLI lifecycle tests cover the accepted shape and a focused skill contract regression prevents guidance drift.（原典 Issue #4125 の節の箇条、元は ID なし）
- **AC-189**: User scenario: concurrent managed-hook regeneration must preserve each operation's selected fallback and a caller's explicit process pin. All five synchronous provider generators and Codex trust metadata must consume the same selected value.（原典 Issue #3839 の節の User scenario、元は ID なし）
- **AC-190**: Acceptance owner: Issue #5609 AC-1..3, including at least twenty consecutive native Windows multiprocess passes, fresh canonical verification, and verified source on origin/develop.（原典 Issue #5609 の節の箇条、元は ID なし）

### 2026-08-05 Addendum — Browser-check stable hook fallback convergence

- **AS-BC-1**: Given Phase-24-migrated settings and an older checkout-built GUI, when browser-check starts, then Claude/Codex/provider settings retain a stable public/logical fallback and do not contain the checkout `target/debug/gwtd` path.
- **AS-BC-2**: Given a current checkout that must exercise edited hook code, when an Agent launches inside browser-check, then `GWT_BIN_PATH` selects the checkout binary at runtime without changing the persisted stable fallback.
- **AS-BC-3**: Given no installed public `gwtd`, when browser-check prepares its environment, then generated hooks use logical `gwtd`, fail open if unresolved, and never become tied to the temporary isolated HOME or worktree lifecycle.
- **AS-BC-4**: Given any provider config regresses after debug GUI startup, when browser-check performs its readiness check, then it stops before user handoff with a concrete managed-hook convergence diagnostic.

### LC — 完了済みWorkを保つbuild技能の終了（有限修復）

- **AS-LC-01**: exact current Blocked/Done/active skill/非空reasonなら技能だけinactiveへ。Work/ECR/旧FAIL/上限は不変。
- **AC-927**: 実際に入れた gwt で、実装エージェント本人のセッションが「Blocked・Work は完了・技能は動作中」に自然になったとき、本人の `build.abort` で AS-LC-01 が成り立つ。条件を人工的に作らない。別のセッションに代行させない。この測定だけのために課題を起動しない。（検証方法：自然に起きたときの記録）（FR-LC-001。Issue #1935 の T-LC-908 から移した。v20 r2 までは AC-920 と書いていたが、#8840 の AC-920 と同じ番号だったので、後から入ったこちらの番号を変えた）
- **AS-LC-02**: Blocked+Active/Discarded Workやinactive replayは既挙動を維持。
- **AS-LC-03**: Active ECR/Completed、foreign/曖昧/欠測は新例外へ入らず、正当な既経路を保護。
- **AS-LC-04**: snapshot後の世代/Session/技能変更・保存I/O失敗は後継状態を壊さず成功としない。
- **AS-LC-05**: diagnosisと実操作が一致し、通常未完了ActiveのStopと既#4623 fallbackを保持。
- **AS-LC-06**: 通常検証・review・配布後だけ正規本人が新経路を利用でき、旧診断の再開や親受入へ流用しない。

### 段落単位の欠けの補完（2026-12-10、原典の「Acceptance:」段落、補完時に付番）

- **AC-908**: #4125 AC-1 through AC-3 are the owner checklist. Both distributed gwt-execute assets document the accepted params; existing CLI lifecycle tests cover the accepted shape and a focused skill contract regression prevents guidance drift.（補完 2026-12-10：原典 spec コメント 6623555809 279 行、「Issue #4125: build lifecycle owner parameter alignment」の「Acceptance:」段落。直前の ID は FR-014r。元は ID なし、補完時に付番）
- **AC-909**: offline/unmatched socketでrepairをqueueせず、live送信とread recoveryは維持。lost repairは旧replyを採用せずunknownを保持し、通常read/refreshが前回修復結果を誤って消さない。同rootはbusyの相関付きerror、別rootは並行可、正常/IO error/spawn失敗/closure破棄でflight解放。元のlive headed暗明で安全なmanaged command driftがGUI repair後に期待bytesへ戻り、no-opを見逃さない。fresh完全matrix、独立review/threads、必須CI/scoped coverageと通常配送まで継続。（補完 2026-12-10：原典 spec コメント 6623556045 77 行、「2026-11-03 PR6687 review remediation Plan」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-910**: 元Completed restore/terminal convergenceの既存testsを追加した全canonical matrixにPASS、元のassertは不変、失敗時は既tracing captureでboundary errorを出す。修正後exact-head必須CI/coverage成功まで配送を完了扱いにしない。前2FAIL/旧UNKNOWNを保存。（補完 2026-12-10：原典 spec コメント 6623556045 94 行、「2026-11-03 repeated coverage failure: bounded existing dependency repair」の「Acceptance:」段落。元は ID なし、補完時に付番）

### 振る舞いを変えない変更の分岐（2026-12-21、Issue #8815）

- **AC-911**: 配布される `gwt-execute` の手順に、3 モード共通の分岐が 1 つあり、入口の 1 問、変更前に通すテスト、同じ期待値での再実行、差分確定時の見直しが書かれている。Claude 向けと Codex 向けの内容は一致する（検証方法：配布スキルの契約テスト。FR-218〜FR-221・FR-223・FR-226）。
- **AC-912**: 振る舞いを維持する変更の試行で、約束した振る舞いのテストが変更前後の両方の版で同じ期待値のまま通った記録が残り、変更前の成功が RED と記録されていない（検証方法：試行の PR と検証記録の確認。FR-220〜FR-222）。
- **AC-913**: 維持する部分と変える部分が混じる変更の試行で、維持する部分だけに分岐が使われ、変える部分には RED → GREEN の記録がある（検証方法：試行の PR と検証記録の確認。FR-219・FR-221）。
- **AC-914**: 着手時の回答に漏れた既存の副作用（例：失敗通知の再送で試行数が二重に増える）を含む変更の試行で、差分確定時の見直しが漏れを挙げ、変更前の版での観測か「未確認」のどちらかが記録される（検証方法：漏れを仕込んだ試行の記録の確認。FR-223）。
- **AC-915**: 次の 2 つを別々に満たす。(1) 維持部分を覆う既存テストが十分なら、その部分のために新規テストを追加しない。(2) 可逆な最小案に、この分岐を理由とする承認待ちを追加しない。変える部分の RED と、元に戻しにくい判断の承認は、この基準の違反に数えない（検証方法：試行の差分と記録の確認。FR-220・FR-221・FR-224）。
- **AC-916**: gwt リポジトリの AGENTS.md と `gwt-execute` が、維持する部分に RED を求めない点で一致している（検証方法：両方の文面の確認。FR-226）。
- **AC-917**: 再演の報告に、席の手順と PM の認定の結果が別々に示され、それぞれに不要な保留・停止の件数と追加時間があり、判定者に正解を伏せたことが記録されている（検証方法：再演の報告の確認。FR-228）。
- **AC-918**: オーナーの昇格の決定が記録されるまで、FR-227 の候補を理由に完了認定が保留されない（検証方法：完了認定の仕様と認定の記録の確認。FR-227・FR-229）。

### SKILL.md の読み込みに必要な項目のビルド時検証（2026-12-21、Issue #8829）

- **AC-919**: `name` か `description` を欠くか空である SKILL.md と、frontmatter のない SKILL.md で、ビルドが失敗する。対象は FR-230 の範囲とする。git が使える場合は非 ASCII 名と入れ子の追跡ファイルを含み、git が使えない場合は直下のディレクトリとリンク先の追跡外スキルを含む。正常な非 ASCII 名の追跡ファイルは通り、作業ツリーから消えた追跡ファイルではビルドを失敗させない。ファイルやディレクトリを権限不足などで検査できない場合は、パスと原因を伴ってビルドが失敗する。不正な YAML のときの失敗の文面、`cargo:rerun-if-changed` の出力、現在の SKILL.md 全件の通過は変わらない（検証方法：`validate.rs` のユニットテストと、build.rs を単体で実行する観測。FR-002・FR-230）。

### 着手前の下調べ（2026-12-21、Issue #8840）

- **AC-920**: Claude Code 版と Codex 版の `gwt-execute` の 3 モードに共通する `references/modes.md` の「Behavior-preserving branch」節の手順 1 と手順 5 を確認する。手順 1 では既存の調査・`gwt-search` の活用が推奨され、検索の実行や実行有無の記録を必須とせず、「約束なし」を含めて次の区別がある。対象版で根拠が揃えば追加の追跡は不要、経路の一部が不明なら 1 操作のその区間だけ追跡を推奨、検索で見つからなくても不在と断定せず、裏付けられない部分は「未確認」と明記する。手順 1 に外部境界での読み取りの範囲、予想と実測の区別、調査中の編集と実装に合わせた仕様の自動書き換えの禁止、差異の扱い（担当範囲内の通常対応、正本間の不一致による判断保留と担当 Issue での解決、範囲外の既存 Issue 確認と起票条件）が示されている。手順 5 では記録を再利用し、変更した既存経路すべてを照合する（検証方法：配布する両版の `references/modes.md` について、各項目の存在と内容の一致を契約テストで確認する。FR-231・FR-232）。
- **AC-921**: OpenCode と OpenClaw のつなぎを偽の gwtd と動かすと、利用者のターンだけが、発言と最後の返事つきで 1 回ずつ届き、gwt が終わりを止めたときに続きが 1 回始まる。Hermes Agent のプラグインも同じ動きをし、起動した時の指示を 1 回だけ渡す。Hermes Agent では、ツールの停止が Hermes の読む形で返り、始まりの文脈が最初の発言と一緒に 1 回だけ渡る。（検証方法：`provider_hooks.rs` と `provider_event.rs` のテスト）（FR-233）（2026-12-25 のオーナー決定により、OpenCode、OpenClaw、Hermes Agent は対応ツールではない。前に書き出した物は残し、新しくは書き出さない。後継は specs/core/tools-and-accounts.md の FR-055）
- **AC-922**: 例の一覧のとおりに、gwt の PreToolUse が操作を拒否し、ほかを通す。ファイルの無いリポジトリ、Codex 以外の CLI、Bash 以外のツールでは拒否しない。ファイルが壊れているときは拒否する。gwt のリポジトリの追跡ファイルに、独自の Codex のフックは無い（FR-234）。
- **AC-923**: 前の日に始めた議論を、日付を渡さずに `completed` と更新すると、前の日の entry が終わり、今日の日付の entry は増えない。別のセッションの entry と、終わった entry は更新の対象にしない。（FR-107）
- **AC-924**: 確認が止めた Stop では Board に「次の指示待ち」が載らず、状態は Running のままになる。中断したターンの Stop では、確認が残っていても状態は Idle になり、1 件だけ載る。ロック待ちで落ちた Stop は、後から記録し直せる。間に別のイベントが入った時は、その状態が残る。Claude Code の設定に `PostToolUseFailure` の登録が 1 件だけあり、作り直しても増えず、利用者の登録は残る。締め切りを過ぎた発言でも、催促の印が残り、次の発言で同じ催促が出ない（FR-235）。
- **AC-926**: gwt が起動した 2.1.78 以上の Claude Code には、すべての理由を受ける `StopFailure` の登録が 1 件あり、2.1.335 以上には `Interrupt` の登録も 1 件ある。それより前の版、版の分からない物、コンテナの中の物には渡さない。作業場所の設定ファイルには、2.1.77 の Claude Code が知っている名前だけがあり、前の gwt が書いた `StopFailure` は作り直しで消え、利用者が自分で書いた物は残る。Codex の設定には無い。エラーで終わると、待機中になって理由が出る。契約の上限の断りが届いた言葉だけにあり、画面に無くても、上限で止まったものになる。混雑なら 60 秒後に 1 回だけ続けるように伝え、また止まれば伝えない。支払いなど人にしか直せない理由では伝えない。同じエラーが 2 回目に出ても、待機中になる。開き直した会話に前のエラーの文が描かれても、止まった印にも、サインイン切れの記録にもならない。割り込むと、動いていない印になり、起動し直しても続けるように伝えない（FR-237）。
- **AC-928**: PM の作業場所とタスクの作業場所で、gwt がスキルを何度も置き直す間、別のところから `gwt-pm`、`gwt-coordination`、配布したスキルのファイルを読み続けても、「無い」にも、書きかけにもならない。無くなった参照のファイルは消える（FR-238）。

## 非機能要件

- **NF-001**: 管理対象 Claude/Codex hook の再生成は、ユーザー定義 hook と無関係な top-level 設定の 100% を保持しなければならない。（原典 NFR-001）
- **NF-002**: Worktree へのスキル配布は 1 秒以内に完了する。（原典 NFR-002）
- **NF-003**: No additional shim process or per-hook filesystem search is introduced.（原典 NFR-HBIN-001）
- **NF-004**: Existing user hooks, unrelated top-level settings, Codex trust ownership, and provider-scoped materialization boundaries are preserved.（原典 NFR-HBIN-002）
- **NF-005**: UI changes reuse the existing Managed Hooks detail surface and Operator Design System; no new modal, overlay, color palette, or user-facing Japanese text is introduced.（原典 NFR-HBIN-003）
- **NF-006**: Hook preparation scales with actual uses, independent of the number of registered idle worktrees. Startup and PaneCreate retain their existing performance budgets.

## 依存仕様

- Runtime Daemon（#2077）：managed hooks / skills / Docker alignment の責務分界と outward surface 契約の相手方。
- GWT CLI（gwt-cli）：`gwt hook` サブコマンドファミリーの owner（hook dispatch の実体）。
- PM エージェント（#3431）：SPEC-3248 経由で managed-hook 配布と health/doctor 基盤を本仕様へ委譲。
- Issue Monitor（#3273）：FR-022 / FR-014s の supersede 先。
- Workspace / Work（#3214）：FR-036 の語彙 supersede 先、work-notes memory（SPEC-3214）。
- プロセス環境の thread-local seam（process-env-thread-local-seam、#4072）：materialization pin isolation の serialization gate の一部（N4/N10）。
- セマンティック検索基盤（semantic-search-infrastructure）：gwt-search の検索実装の owner。
- 実行 owner Issue 群：#3398（stable hook binary routing）、#3393（recovery）、#3510（pane.list）、#3534（Windows launch preparation）、#3567（per-destination resolver）、#3830（pane endpoint authority）、#3839（pin isolation）、#4125、#4172（入力遅延診断）、#4195、#4267、#4623（LC fallback）、#4798、#4896（Windows 実機 Codex 起動）、#4956、#5270、#5609。
- Issue の完了認定と精算（issue-completion-settlement）：観測・認定・精算の分担と、通常の基準に必要な証拠の owner。FR-227〜FR-229 はこの分担の上で候補と昇格の手順だけを定める。

## 変更履歴

- v25 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。対応から外した 3 つのツールのつなぎは、新しく書き出さないことを明記した（FR-233・AC-054・AC-921）。
- v20 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 9 件に、廃止または置き換えの印を付けた（AC-011、AC-014、AC-016、AC-037、AC-061、AC-124、AC-128、AC-130、AC-143）。
- v20 r1（2026-12-26、#7007、全体のモックとの比べ直し）：意味変更。利用者のスクリプトに、行ごとの入り切りと、ツールを使う前後のタイミングを足した（FR-236・AC-925）。
- v1（2026-12-04、#8148）：Issue #1935 から転記。原典はコメント格納型（2026-11-04 再投稿）。ID 無し要件への付番（FR-201〜FR-215）と SC→AC の通し対応づけを行い、対応は転記注記と各節に記録した。2026-07-28 の supersession note と 2026-11-01 の委譲注記を差異・委譲注記として記録し、原文どおり転記した。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B19 として、項目210 を統合し、FR-216・AC-108 を追記した。対応表は specs/MIGRATION.md を参照。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1927（SPEC-9: インフラ — ビルド配信・Docker UI・組込スキル・フック）の US-3（エージェント起動時の埋め込みスキル配布）・US-4（管理対象 Claude/Codex hook 設定の生成）・US-5（方法論ベースのスキル統合）・US-6（設計フェーズへの DDD 統合）・US-7（アーキテクチャフィードバックループ）の DESIGN ドメイン分を本仕様へ束ねた。根拠は #1927 自身のドメイン分割コメントで、配分先として #1935 が明示されている。本仕様の対象範囲（埋め込みスキル bundle の配布、managed hook 設定の生成と self-heal、方法論ベースのスキル群、Coordination Guidance の生成、health/doctor 基盤）がこの配分に対応する。#1927 の残りの US も全て後継が確定している（US-1 は release-flow、US-2 は docker-devcontainer-ui、US-8 は semantic-search-infrastructure へ束ね）。#1927 は COMPLETED クローズされたもので、不採用ではない。
- v1 r4（2026-12-08、#8149）：原典（Issue #1935 の spec コメント 6623555470 / 6623555809）の現行版に ID つきの定義行があり本ファイルに定義行が無かった 12 件（FR-033h・FR-033i・FR-033j、FR-BC-001〜FR-BC-004、FR-HBIN-011・FR-HBIN-012、SC-033h・SC-033i・SC-033j）を、原典の ID と文面のまま追加した。既存の行は変更なし。
- v2 r1（2026-12-09、#8149）：原典（Issue #1935 の spec コメント 6623555809、「Issue #4267: Provider-specific generated guidance」）で FR-4267-2 の直後に続き、仕様のどこにも無かった「Acceptance: …」の行（FR-4267-1・FR-4267-2 の受け入れ条件と、足してはならないものの列挙。1 行）を、FR-4267-2 の行の末尾へ原文のまま戻した。ID・既存の文面・ほかの行は変えていない。
- v3 r1（2026-12-09、#8149）：原典（Issue #1935 の spec コメント 6623555470 / 6623555809）に同じ ID の定義が無い行 130 件と、原典の ID なしの規範的な箇条を照合した。FR-212 に、落ちていた「#4798 AC-2 clarification」の後半 1 文と原典の見出し語を戻した（差し替え 1 件）。原典に在って仕様に無かった受け入れシナリオ・成功基準・受け入れの箇条 82 件を AC-109〜AC-190 として、ID つきの AS-BC-1〜4・AS-LC-01〜06（10 件）を原典の ID のまま、2026-05-13 Review closure の closure contract を FR-217 として足した。対象外の節に、原典の Out of Scope の項目 11 件（2026-08-04 Update 4、2026-08-12 Correction 3、Phase 29 Addendum 2、Issue #4125 の節 1、Issue #5609 の節 1）を足した。振る舞いの節の Issue #4125 の段落に、訳で落ちていた条件を含む原文 2 箇条を併記した。ほかの行は変更なし。
- v4 r1（2026-12-10、#8149）：段落単位の欠け 10 件を原典（Issue の spec コメント）から補った（オーナー裁定 2026-12-10「原典から補って着地させる。補った箇所が分かる形で」）。対象外に 7 行（「Out of scope:」「Non-goals:」の段落）、受け入れ基準に AC-908〜AC-910 の 3 行（「Acceptance:」の段落。元は ID なし、補完時に付番）。文面は原典のまま、補った行は行末に「補完 2026-12-10」と出所を付けた。既存の行は変更なし。
- v6 r1（2026-12-21、#8815）：振る舞いを変えない変更の分岐を追加した（US-9、FR-218〜FR-229、AC-911〜AC-918、用語 2 件、対象外 3 行、依存仕様 1 件）。FR-019 に、維持する部分は RED を求めない旨の補足を付けた。根拠は Issue #8815 の 2 席の議論と収束判定（コメント 7890332267・7890411731）、第2段の目的を定めた裁定77（コメント 7890955907）、合意との監査（コメント 7890983386）。ほかの行は変更なし。
- v7 r1（2026-12-21、#8829）：SKILL.md の `name` と `description` のビルド時検証を、Claude Code と Codex に同じスキルを配る gwt 共通スキルのビルド規則として追加した（FR-230、AC-919）。FR-002 に補足を付けた。根拠は #8829 の試行3、その差分確定時の見直しで見つけた git が使えない場合の検証対象の扱い、監査（#8829）で指摘された検証対象の範囲・非 ASCII のパス・根拠の訂正と、再監査で指摘された走査段階の権限エラーの扱い。ほかの行は変更なし。
- v8 r1（2026-12-21、#8840）：着手前の下調べで既存の調査とプロジェクト検索を活用し、経路の追跡を根拠が不足する区間に絞った。検索の任意性、未確認点の記録、差異の扱いと監査との境界を明記し、差分確定時の照合範囲は維持した（FR-231・FR-232、AC-920）。
- v9 r1（2026-12-24、#1935）：Issue #1935 に残っていた T-LC-908（自然に起きたときだけ測れる受け入れの確認）を AC-920 として移した。修復のコードは配送済み。振る舞いの変更はない。
- v10 r1（2026-12-25、#8149）：フックの所有を台帳で決める決定と、AGENTS.md へ書かない裁定（2026-12-08）、担当の Issue による停止の撤去に合わせ、FR-004a・FR-033f・FR-209・FR-HUX2-007、AC-043・AC-044・AC-118 に置き換え・廃止・補足を明記した。文面は変えていない。
- v11 r1（2026-12-25、#8152）：OpenCode、OpenClaw、Hermes Agent のつなぎが gwt に届けることと、返事の渡し方を FR-233・AC-921 として追加した。今までのつなぎは、各ツールの今の版と名前や形が合わず、OpenCode ではターンの始まりと終わりが、OpenClaw ではターンの終わりが届かず、Hermes Agent では文脈とツールの停止が効いていなかった（公開されている型とソースで確認）。
- v12 r1（2026-12-25、#8152）：意味変更。OpenCode と OpenClaw にも gwt のスキルを書き出す（FR-033o・FR-033s）。この 2 つにはフックだけがあり、スキルが無かったので、PM にも担当にも gwt の決まりが届いていなかった。
- v13 r1（2026-12-25、#1935）：意味変更。FR-033r の除外の区間は、同じリポジトリのほかの worktree が置いた提供元のパスを残し、gwt が書く `docker-compose.gwt.override.yml` を必ず含む。除外のファイルは全 worktree で 1 つなので、最後に起動した worktree の都合で書き換えると、ほかの worktree の gwt のファイルが未追跡に見えていた。
- v14 r1（2026-12-25、#8670）：意味変更。リポジトリが決めた直接操作の抑止を、gwt の PreToolUse でも行う（FR-234・AC-922）。拒否する範囲は裁定76 のまま。補助フックを gwt 本体のフックへ移すオーナーの決定（2026-12-25）による。作業場所ごとの承認待ちで担当が始まらないこと（agents-never-stop AC-1）を無くすため。
- v15 r1（2026-12-25、#1935）：意味変更。FR-107 に、日付を渡さない `discussion.update` が続ける entry を加えた（AC-923）。日をまたいで終えた議論の前の entry が `active` のまま残り、そのセッションの終了を止め続けることがあったためである。
- v16 r1（2026-12-25、#1935）：意味変更。ターンの終わりの届け方を FR-235・AC-924 として決めた。止めたターンの終わりを Board に掲示していたこと、答えを受け取れない終わり方や、失敗した道具の呼び出しの後に「動作中」が残っていたこと、時間切れの時に終わりの記録と催促の印が失われていたことを直すため。FR-014n に順序の補足を付けた。
- v17 r1（2026-12-25、#7007、#8149、オーナー決定）：意味変更。フックの画面を無くした。gwt が入れた設定は gwt が自分で直し、直せない時だけツールの行に理由を出す（FR-HUX2-003、AC-060）。利用者のスクリプトの登録は、設定の「This project」に移した（FR-216、AC-108）。
- v18 r1（2026-12-27、#3616）：意味変更。使用上限で終わったターンの合図を読むことを FR-237・AC-926 として加えた。上限の知らせが画面に出てから、gwt が上限と決めるまでに 2 分かかっていたため。
- v19 r1（2026-12-27、#3616）：意味変更。`StopFailure` を設定ファイルに書くと、2.1.77 以前の Claude Code で gwt のフックが全部効かなくなるため、版を確かめた起動にだけ渡す（FR-237、AC-926）。番号は、並行して作っている変更の FR-236・AC-925 と重なっていたので、付け直した。
- v20 r3（2026-12-27、#8149）：意味を変えない整理。AC-920 が 2 つあったので、後から入った T-LC-908 の方を AC-927 にした。
- v21 r1（2026-12-27、オーナーの発言）：意味変更。Claude Code の `StopFailure` を上限のほかの理由でも受け、`Interrupt` も受ける（FR-237、AC-926）。上限のほかのエラーは画面の文だけで見分けていて、人が割り込んだ担当は「動いている」のまま残り、30 分後に続けるように促されていたため。
- v22 r1（2026-12-27、#8149）：意味変更。契約の上限の断りを、`StopFailure` に付いた言葉からも読む（FR-237、AC-926）。断りが画面に無いと、混雑の時の言葉が出て、ほかの契約にも次のツールにも移らなかった。
- v23 r1（2026-12-28、#1935）：意味変更。スキルを置き直す時に、先に消さず、1 つずつ置き換える（FR-238・AC-928）。gwt が作るスキルは、置き直すたびにフォルダーごと消えていて、その間に読んだ PM が「ファイルが無い」で止まることがあった。
- v24 r1（2026-12-28、#8670）：意味変更。v14 で残していた gwt のリポジトリの補助フックを外す（FR-234・AC-922）。Codex が新しい作業フォルダーごとに承認を求め、担当がそこで止まっていた。拒否する範囲は、gwt の PreToolUse が今までどおり受け持つ。gwt がほかのフックを承認しない決まりは変えない。
