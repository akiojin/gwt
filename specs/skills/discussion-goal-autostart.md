---
id: discussion-goal-autostart
title: gwt-discussion 確定時の /goal 自動開始 — Codex native Goal と gwtd pane send 自己注入
area: skills
version: 4
revision: 1
status: current
depends_on:
  - skill-system-and-hooks
issues:
  - 3050
supersedes_issues:
  - 3050
---

# gwt-discussion 確定時の /goal 自動開始 — Codex native Goal と gwtd pane send 自己注入

> 転記注記：出典は Issue #3050 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed。2026-06-15 Amendment と 2026-07-17 Amendment を含む）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜7 を AC-001〜AC-007 へ、2026-07-17 Amendment の SC-001〜SC-004 を AC-008〜AC-011 へ、成功基準を AC-012〜AC-016 へ対応づけた。FR-001〜FR-014 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。2026-07-28 のコメントによる FR-010 / FR-004 の前提変更は差異注記として記録し、本文は原文どおり転記した。

## 目的と対象範囲

gwt-discussion は Action Bundle を確定して exit するが、その後の実行継続は agent の自発性と user の追加プロンプトに依存している。Codex CLI（0.128.0+）と Claude Code（v2.1.139+）の両方に、検証可能な停止条件へ向けて turn を跨いで作業を継続する /goal 機能が追加され、gwt は既に Codex を `--enable goals` で起動している（`crates/gwt-agent/src/launch.rs`）。

ユーザー要望は「gwt-discussion スキルでは、何をするべきか確定した時点で、/goal が呼び出されるようになる」こと。2026-06-12 の gwt-discussion で設計を確定した。

開始主体は runtime 間で非対称である。Codex は公式に model が Goal を開始できる（OpenAI cookbook の tool contract）。一方 Claude Code の /goal は built-in slash command（session-scoped prompt-based Stop hook の wrapper）であり、agent が自己起動する公式経路が無い。このため Claude Code 向けに gwtd pane send（self-only の PTY 入力注入）を新設し、agent が自分の pane に /goal 行を queue して turn 終了後に submit させる方式を採用する。

2026-06-15 Amendment の背景：最初の実装は承認後に goal を開始する手順を文書化したが、実際の gwt-discussion turn は後の user 承認が届く前に終了する。したがって gwt-discussion は exit 前に明示的な pending Goal Start を `.gwt/discussion.md` に永続化しなければならず、managed hooks が承認 turn でその pending 状態を提示し保護しなければならない。

2026-07-17 Amendment の背景：pane/hook bearer の権限を、サーバー権威の project+Session capability へ移す（FR-011〜FR-014）。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- 他 agent の pane への入力注入（agent 間コマンド送信）。必要になったら別 SPEC。
- gwt GUI からの goal 状態表示・管理 surface。
- gwt 自身による goal 相当機能（managed Stop hook ベース）の実装。
- Codex native Goal 開始のための gwt 側追加実装（既存の `--enable goals` 起動フラグを利用する）。

## 用語

- **Goal**: runtime（Codex / Claude Code）の /goal 機能が管理する持続目標。検証可能な停止条件を持ち、条件成立まで turn を跨いで作業を継続する。
- **Action Bundle**: gwt-discussion Phase 5 の確定成果物。次に実行すべきアクション群。
- **goal condition**: Action Bundle から組み立てる停止条件文。検証可能な end state、確認方法、制約を含む。
- **pane send**: gwtd pane の新設 action。指定 pane の PTY stdin にテキストを注入する。本仕様では self-only。
- **self-only**: 注入対象を呼び出し agent 自身の session（GWT_SESSION_ID）に紐づく pane に限定すること。
- **user verification ゲート**: PR create/update 前に user の視覚検証 confirmed を必須とする既存の運用ゲート。
- **pending Goal Start**: 承認 turn での開始のために `.gwt/discussion.md` に永続化された、未決済の Goal 開始状態。

## 振る舞い

gwt 上で gwt-discussion を実行した user は、議論が Action Bundle まで確定した時点で、確定済み作業が /goal として自動登録され、追加プロンプト無しで完了条件まで作業が継続されることを期待する。

1. **Codex native 開始**: Given Codex（goals 有効）で gwt-discussion が Phase 5 に到達し user が Action Bundle を承認した、When skill の指示に従い agent が Goal を開始する、Then objective は Action Bundle 由来の検証可能な停止条件を含み、Goal が active になる。
2. **Claude Code pane 注入**: Given Claude Code（v2.1.139 以上、trust 受諾済み）で同条件、When agent が pane send で `/goal <condition>` を自 pane に注入する、Then turn 終了後に /goal 行が submit され Goal が active になる。
3. **self-only 拒否**: Given agent が他 session の pane ID を指定して pane send を呼ぶ、When コマンドが実行される、Then 注入は拒否されエラーが返る。
4. **失敗時の報告と手動提示**: Given /goal を開始できない環境（Claude Code が v2.1.139 未満、trust 未受諾、pane send 失敗、goals 無効）、When Phase 5 の /goal 開始が失敗する、Then agent は失敗理由を明示報告し、組み立て済み `/goal <condition>` 行を user が手動で打てる形で提示し、discussion の exit は継続する。
5. **Approval-turn reminder**（2026-06-15 Amendment）：Given gwt-discussion が自律 follow-up 用の Action Bundle を用意して exit した、When 次の user prompt が bundle を承認する、Then managed UserPromptSubmit hook が実装作業の開始前に pending goal condition と runtime 別の開始経路を提示する。
6. **Mutation guard before start**（2026-06-15 Amendment）：Given pending gwt-discussion Goal Start が存在する、When agent が goal の開始・skip・失敗記録の前にファイルを編集したり変更系の実装コマンドを実行しようとする、Then workflow policy がその変更をブロックし、必要な bookkeeping 経路を示す。
7. **Pending state settlement**（2026-06-15 Amendment）：Given pending Goal Start が開始・skip・失敗のいずれかになった、When agent が対応する `gwtd discuss goal-*` 状態を記録する、Then その proposal に対する pending reminder と mutation guard は発火しなくなる。

## 機能要件

- **FR-001**: gwtd pane に send action を追加し、指定テキストを対象 pane の PTY stdin に注入できなければならない。
- **FR-002**: pane send は呼び出し元 agent 自身の session（GWT_SESSION_ID）に紐づく pane のみを対象とし、他 pane の指定はエラーで拒否しなければならない。
- **FR-003**: gwt-discussion skill の Phase 5 は、Action Bundle 確定かつ user 承認後に goal condition を組み立て、Codex では native に Goal を開始し、Claude Code では pane send で `/goal <condition>` を自 pane に注入する手順を定義しなければならない。
- **FR-004**: goal condition は検証可能な停止条件と turn/time cap の指針を含み、PR 作成の user verification ゲートを侵害しない（PR create/merge を goal の停止条件にしない）ことを skill 文言で強制しなければならない（2026-07-28 コメントで新方針との整合確認が求められている。下記の差異注記を参照）。
- **FR-005**: /goal 開始の失敗時、agent は失敗を明示報告し、手動実行可能な `/goal <condition>` 行を提示したうえで exit を継続しなければならない（silent skip 禁止）。
- **FR-006**: gwt-discussion skill 文言の変更は `.claude/skills/` と `.codex/skills/` の byte 同一を維持しなければならない。
- **FR-007**（2026-06-15 Amendment）: `gwtd discuss` must support pending Goal Start bookkeeping for a resolved proposal: `goal-pending`, `goal-started`, `goal-failed`, and `goal-skipped`.
- **FR-008**（2026-06-15 Amendment）: `.gwt/discussion.md` must store the pending goal condition and state in the chosen proposal so the approval turn can recover it after the original discussion turn has exited.
- **FR-009**（2026-06-15 Amendment）: `UserPromptSubmit` managed hook output must append pending Goal Start context, including the proposal, goal condition, Codex native start path, Claude Code `gwtd pane send` path, and settlement commands.
- **FR-010**（2026-06-15 Amendment）: `PreToolUse` workflow policy must block mutating implementation work while a pending Goal Start exists, while still allowing `create_goal`, `gwtd pane send`, `gwtd discuss goal-started`, `gwtd discuss goal-failed`, `gwtd discuss goal-skipped`, workspace identity updates, and Board posts.（2026-07-28 コメントで前提変更が記録されている。下記の差異注記を参照）
- **FR-011**（2026-07-17 Amendment）: The pane/hook bearer MUST authenticate a server-side principal bound to the canonical project root and immutable gwt Session id. A client-supplied Session id, pane id, cwd, or project path MUST NOT grant authority. Reissuing a capability rotates only the matching `(project, Session)` principal.
- **FR-012**（2026-07-17 Amendment）: Agent pane traffic MUST use the dedicated authenticated listener and a minimal internal request model. Pane clients MUST NOT authenticate as browser clients or subscribe to browser-global state/event broadcasts.
- **FR-013**（2026-07-17 Amendment）: Pane input remains self-Session only. Agent lifecycle close MAY target another window only after runtime proves it belongs to the authenticated canonical project. Initial snapshots, later workspace snapshots, and terminal snapshots MUST be filtered to that project and its authorized window ids.
- **FR-014**（2026-07-17 Amendment）: Generated managed hooks MUST replace the exact gwt-owned command while preserving unrelated hooks, and Host/Docker/Podman launches MUST receive the project+Session bridge URL/token through environment-only transport with runtime-specific host reachability.
- **FR-015**: 開始待ちの Goal による制限と案内（FR-009・FR-010）は、その Goal を記録したセッションにだけ適用する。議論の記録はプロジェクトの全セッションで共有するため、記録の `Origin Session` と自分のセッションが違う場合は対象にしない。ただし、記録したセッションと同じ会話を続けているセッション（gwt の起動し直し、再開、アカウントの替えで番号だけが変わったもの）は、記録したセッションと同じとみなす。`Origin Session` の無い記録と、自分のセッションを特定できない場合は、これまでどおり対象にする。Goal の状態と次の質問を書き換える操作（FR-007）も同じ範囲に限る。同じ名前の提案が複数ある時は、開始待ちのもの、次に自分のセッションが記録したものを選ぶ。別のセッションが記録したものしか無い時は、何も書き換えずに断る。

差異注記（2026-07-28 コメント、原文どおり転記し前提変更を記録する）：ユーザー判断（#3214）により Intake/Execution の行動レーンが廃止される。FR-010 は lane 廃止後も有効だが、同じ `PreToolUse` チェーンから lane 別の code-edit guard（`evaluate_lane_code_edit_guard`、pending-goal guard より前に評価されていた）が削除されるため、gate の並び順と相互作用の再確認が必要とされた。FR-004 については、`autonomous_mode` 既定 ON + `auto-merge` 既定付与という新方針と整合性の確認が必要とされた（無人運用では user verification ゲート自体の位置づけが変わる。#3200 の amendment と合わせて、どこに人間の確認が残るのかを明示すること）。本仕様自体は存続する（gwt-discussion 確定時の Goal 自動開始は lane 非依存の機能であり廃止対象ではない）。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（Codex native 開始）の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（Claude Code pane 注入）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（self-only 拒否）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（失敗時の報告と手動提示）の期待結果を満たす。
- **AC-005**: 受け入れシナリオ 5（Approval-turn reminder、2026-06-15 Amendment）の期待結果を満たす。
- **AC-006**: 受け入れシナリオ 6（Mutation guard before start、2026-06-15 Amendment）の期待結果を満たす。
- **AC-007**: 受け入れシナリオ 7（Pending state settlement、2026-06-15 Amendment）の期待結果を満たす。
- **AC-008**: SC-001（2026-07-17 Amendment）— Adversarial capability tests reject equal Session ids from another project, stale rotated tokens, cross-Session input, and cross-project close before PTY/runtime dispatch.
- **AC-009**: SC-002（2026-07-17 Amendment）— Snapshot and broadcast tests prove pane clients receive no recent-project list, foreign project tab, foreign terminal snapshot, or browser-global event.
- **AC-010**: SC-003（2026-07-17 Amendment）— Hook generation tests prove exact managed-command replacement and unrelated-hook preservation with byte-identical Claude/Codex gwt-discussion assets.
- **AC-011**: SC-004（2026-07-17 Amendment）— Host/Docker/Podman command tests prove the dedicated route, runtime alias translation, and absence of bridge secrets from argv, URL queries, logs, and Debug output.
- **AC-012**: `cargo test -p gwt -p gwt-core --all-features` が GREEN（pane send の unit / integration テストを含む）（原典 成功基準）。
- **AC-013**: `cargo clippy --all-targets --all-features -- -D warnings` が成功（原典 成功基準）。
- **AC-014**: pane send の self-only 検証テスト（他 session pane 指定でエラー）が GREEN（原典 成功基準）。
- **AC-015**: gwt-discussion SKILL.md の Phase 5 に /goal 手順（Codex native / Claude Code pane send / 失敗時報告と手動提示）が含まれ、`.claude` / `.codex` 間の diff が空（原典 成功基準）。
- **AC-016**: 手動検証： Claude Code agent pane で pane send により /goal が submit され Goal active になることを確認（原典 成功基準。2026-06-12 に confirmed）。
- **AC-017**: あるセッションが Goal の開始を待っている間、同じプロジェクトの別のセッションは変更の操作を止められず、案内も受け取らない。記録したセッション自身は、開始・失敗・見送りを記録するまで止まる（FR-015）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- skill-system-and-hooks（#1935）：managed hooks と gwt-discussion skill の配信基盤の owner。本仕様の hook 提示・ガードはその上に乗る。
- その他の参照（front matter の depends_on には入れない）：Issue #3049（gwt-search skill-not-command fix、同 discussion から分離した兄弟タスク）、#3200 Issue Monitor Autonomous Mode（未転記。FR-004 の確認で連動）、#3248 managed-hooks v2（未転記。`PreToolUse` gate pipeline の owner）、#3214 autonomous 時代の作業モデル（未転記。レーン廃止の出自）。

## 変更履歴

- v4 r1（2026-12-26、#3050）：意味変更。FR-015 に、同じ会話を続けているセッションを、記録したセッションと同じに扱うことを足した。
- v3 r1（2026-12-25、#3050）：意味変更。FR-015 に、Goal の状態と次の質問を書き換える操作も、記録したセッションの提案だけを対象にすることを足した。
- v2 r1（2026-12-24、#3050）：意味変更。FR-015 と AC-017 を追加。開始待ちの Goal による制限を、記録したセッションだけに適用する。
- v1（2026-12-04、#8148）：Issue #3050 から転記。受け入れシナリオ・Amendment の SC・成功基準へ AC 番号を付番した。
