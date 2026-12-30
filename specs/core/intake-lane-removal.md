---
id: intake-lane-removal
title: Intake レーン廃止 — Issue/Execution 単一モデルへの移行
area: core
version: 6
revision: 1
status: current
depends_on:
  - autonomous-work-model
issues:
  - 3245
supersedes_issues:
  - 3245
---

# Intake レーン廃止 — Issue/Execution 単一モデルへの移行

> 転記注記：出典は Issue #3245 のコメントに格納された SPEC 本体（`artifact:spec`、コメント ID 5454358837、2026-08-28 再掲版。コメント格納型）。Issue 本文は索引のみ。原典は 2026-07-28〜29 のユーザー裁定で全面改訂された現行形であり、2026-08-05 Amendment（#3384 worktree-form visual identity）と 2026-08-29 Amendment（Stage E、#3571）を含む。受け入れ基準は原典の AC-1〜AC-17 を AC-001〜AC-017 へ対応づけた（原典のチェック欄は持ち越さない）。FR-001〜FR-013 と FR-008a〜FR-008e は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。旧本文（2 レーン再整理および lane visual identity FR-016〜FR-021）は 2026-07-29 の裁定で supersede 済みであり転記しない（経緯は変更履歴と各所の注記に記録）。本 SPEC は PR #3429 で delivery 完了し v9.72.1 に収録された。

## 目的と対象範囲

2026-07-28〜29 のユーザー裁定により、行動レーンとしての Intake / Execution の区別を廃止する。

1. 「Intake/Execution を分けるメリットがない」— 行動制約レーンは廃止する
2. spike レーンも廃止する
3. 概念モデルは **Issue / Execution**（autonomous-work-model（#3214）FR-036/037 の Workspace→Execution 改称裁定をそのまま採用）
4. 「私が想定する Intake は、Execution に Issue 登録向けの特別なスキルや Hooks が追加されるもの」— 登録は独立レーンではなく **Execution の能力**である
5. 使い捨て ephemeral worktree は Execution の単発起動用として存続する（worktree の**形態**であり、行動レーンではない）
6. 登録テンプレートは既定で自動解決適格な Issue を生成する（`- [ ] AC-N:` checkbox 必須 + auto-merge 既定付与・明示 opt-out）
7. 「Hooks によるブロックは、制約がない状態だと制御が効かないため追加しているはずが、制約しかなく何もできないのは制御ではありません」— gate 設計の判定基準（3問テスト）は #3393 が正本
8. 2026-07-31 追加裁定（gwt-discussion）: owner guard（Owner Issue/SPEC is required ブロック）は全撤去する（FR-009）。Inspection（観察専用）モードの機構ごと全廃は独立 Issue #3410 が担う

廃止の根拠として実測された害：

- #3380: Intake 制約が「Issue 登録→自動解決」という目的に奉仕せず、登録コストだけが増加している
- #3356: intake で issue.create が owner guard に塞がれ、登録用セッションが登録できない循環デッドロック
- #3379: board_reminder が intake セッションに workspace.update を促し、配布 guidance と矛盾する
- #3377（解消済み・PR #3399/#3402）: lane 判定の env 漏れが tracked ファイル破壊・テスト 24 件誤動作・push 不能を発生させた
- 本 SPEC 起草セッション自体が intake completion gate に 8 回以上 Stop ブロックされた
- 2026-07-31: owner 未リンクの gwt-discussion セッションで、読み取り専用の `gh issue list --search`、gwt-search skill の正規手順である `$GWT_BIN` 経由の `search` JSON envelope、for ループ + コマンド置換付き read-only `rg` が owner guard に計 4 回誤ブロックされた（allowlist default-deny 分類の false positive。skill が教える手順を hook が塞ぐ自己矛盾）
- 2026-07-31（同セッション続報）: lane code-edit guard が worktree 外の agent 永続メモリ（`~/.claude/projects/<repo>/memory/*.md`）への Write まで production code 扱いでブロックした（FR-002 撤去対象の追加実証）

## 対象外

原典の Out of Scope をそのまま保持する：

- #3393 が扱う gate 群（ECR / verification / settlement / binding / transcript scanner）
- Issue Monitor の自動起動機構そのもの（#3200 / #3164）
- ephemeral worktree の prune / base-ref バグ修正（#3383 / #3371 は独立修正）
- Inspection（観察専用）モードの全廃（#3410 が独立 fix として担う）

2026-08-29 Amendment（Stage E）の対象外：既存 `.intake-*` worktree とディレクトリの prune / 削除（#3383）、互換用 `.intake` filesystem prefix の改称と汎用 `is_ephemeral` 基盤の削除、Work-event intake bookkeeping と汎用 Issue 登録 / advisory フローの削除。

## 用語

- **Worktree form**（2026-08-05 Amendment）: Agent session が使用する worktree の構造的・ライフサイクル上の形態。行動制約や workflow lane ではない。
- **Ephemeral**: gwt の単発起動用に materialize された `.intake` / `.intake-<n>` path で、Git worktree entry が branchless である形態。既に reap 済みの同 path は既存 fallback 契約に従う。
- **Branch-backed**: 上記 Ephemeral 以外の active Agent worktree form。
- **Unknown**: restored window など、active session から worktree form を確定できない状態。
- **Legacy wire adapter**: `lane_kind` field と `intake` / `execution` / `unknown` values を永続化・WebView protocol 互換のためだけに保持し、canonical domain / DOM / user-facing vocabulary へ変換する境界。

## 振る舞い

- 全セッションが同一の挙動（Stop gate・code-edit guard・reduced skill set のいずれも発火しない）で動作し、スキルは全セッションに全量配布される。
- owner 未リンクのセッションからも Issue 登録が完了し、登録テンプレート経由の新規 Issue は AC checkbox と auto-merge ラベルを持って Issue Monitor の適格判定を既定で通過する。
- ephemeral worktree の作成・破棄（単発 Execution）は lane 機構なしで従来どおり動作する。分類・cleanup・prune の挙動は変えない。
- 2026-08-05 Amendment の受け入れシナリオ：`lane_kind: intake` / `execution` / `unknown` を含む既存 workspace state を読み込むと対応する worktree forms になり、再 serialization でも legacy field/value が維持される。titlebar / Window List / Fleet Minimap は worktree-form labels と semantic DOM attributes を一貫して表示し、user-facing copy に Intake / Execution lane を出さない。active session がない restored Agent window は Branch-backed と推測せず Unknown とする。`.intake-*` basename を持つ branch-backed worktree は Ephemeral と誤分類しない。
- 2026-08-05 Amendment の Edge Cases のうち上の項に含まれない 3 項目（原文）：worktree enumeration failure は既存の「path が消失済みの場合だけ ephemeral fallback」契約を維持する。long labels は narrow layout で window title、role/status、window actions を押し出さない。old gwt が新 gwt の保存後 state を読む downgrade path を壊さない。
- 2026-08-29 Amendment（Stage E）の受け入れシナリオ：rail / palette / empty canvas / Add Window surfaces に Intake action や `intake-session` command は存在しない。frontend production code は `open_intake_session` を emit せず、backend は legacy event を未知イベントとして拒否する。汎用 ephemeral-worktree の作成・分類・cleanup と branch-backed `.intake-*` safety は GREEN を維持する。

## 機能要件

### Stage A — intake 行動ゲートの撤去

- **FR-001**: `intake_completion_stop_check` を削除しなければならない。`intake.outcome.*` operation は非強制の bookkeeping として存続してよい。
- **FR-002**: `evaluate_lane_code_edit_guard`（production 編集ブロック）を削除しなければならない。
- **FR-003**: `CURATION_EXCLUDED_SKILLS` / `apply_reduced_skill_set` を削除し、全セッションに全スキルを配布しなければならない。
- **FR-004**: lane 別 guidance / SessionStart onboarding の intake 分岐を削除し、単一 guidance に統合しなければならない。
- **FR-009**（2026-07-31 裁定追加）: `evaluate_owner_guard`（owner 未リンク時の mutating 分類ブロック）と SPEC plan/tasks 未整備ブロック（`requires_spec_plan_tasks`）を削除しなければならない。`requires_owner_for_mutating_work` と ownerless-safe allowlist 分類群も撤去し、owner 未リンクセッションを workflow-policy が一切ブロックしないこと。SPEC-first / TDD の徹底は skills / guidance の導線で維持し、hook では強制しない。（この 1 文は一部置き換え、2026-12-27 に明記：リポジトリが `specs/rules.json` で求めた時は、仕様を決める前の製品のコードの編集を、フックが知らせるか断る。specs/core/spec-management.md FR-049）#3393 が Out of Scope とした「owner guard の全面再設計」は本 FR（撤去）で引き取る。旧 worktree の materialized settings は `gwtd hook workflow-policy` を呼び続けるため、handler は削除ではなく Silent 応答へ縮退させ、他 guard（安全系 block_bash_policy・trusted state・title summary・pending goal）は各 SPEC の裁定に従い存続する。

### Stage B — 登録フローの Execution 統合

- **FR-005**: `gwt-register-issue` / `gwt-register-spec` を全セッションで利用可能にし、owner 未リンクのセッションからも `issue.create` / `issue.spec.create` が通らなければならない（#3356 の解消）。
  - 補足（2026-07-31）: #3273 FR-009（gwt-register-issue への一本化・gwt-register-spec の吸収）が先に実装された場合、本 FR の対象は統一後の登録スキル 1 本に読み替える。
  - 補足（2026-07-31 裁定 8）: 本 SPEC の FR-009（owner guard 全撤去）により登録 operation の開通は撤去で自動達成される。本 FR は「登録スキルが全セッションで配布・案内される」ことの確認に縮退する。
- **FR-006**: 登録テンプレートは `- [ ] AC-N:` checkbox を必須構造として生成し、auto-merge ラベルを既定付与しなければならない（明示 opt-out 付き）。Issue Monitor の autonomous 適格条件（AC checkbox + auto-merge label）と整合させる。（一部置き換え、2026-12-25 に明記：`auto-merge` ラベルを付ける部分と、ラベルで適格かどうかを決める部分は廃止済み（オーナー裁定 2026-12-15、裁定68。割当は PM が決める：2026-12-10）。`- [ ] AC-N:` の形の受け入れ条件を必須とする部分は有効。削除せず明記して残す）

### Stage C — lane 機構の撤去と語彙整理

- **FR-007**: `GWT_SESSION_KIND` env・lane file（`.gwt/session-kind.json`）・`SessionKind` 分岐・intake `LaneProfile` を削除しなければならない。ephemeral worktree 判定は worktree 形態（`is_ephemeral`）として存続し、行動を変えてはならない。
- **FR-008**: `WindowLaneKind` 等の Intake/Execution lane 語彙を worktree 形態ベースへ改称する（#3384 を dependent-follow-up として実行）。
- **FR-008a — Canonical domain vocabulary**（2026-08-05 Amendment）: Rust の canonical view type は `WindowWorktreeForm`、variants は `Ephemeral` / `BranchBacked` / `Unknown` とする。worktree-form predicates と session helper から obsolete Intake 語彙を除去する。ただし filesystem path value `.intake` は互換性のため変更しない。
- **FR-008b — Exact legacy wire compatibility**: persisted workspace state と WebView wire は field `lane_kind` および values `intake` / `execution` / `unknown` を canonical serialization として維持する。旧 payload を新 domain variants へ読み込み、再保存しても field/value bytes の意味を変えない。新 wire schema や migration を導入しない。
- **FR-008c — Canonical frontend presentation**: frontend adapter は legacy wire を semantic forms `ephemeral` / `branch-backed` / `unknown` へ変換する。module/helper/DOM data attributes/CSS selectors は worktree-form 語彙へ統一し、titlebar / Window List / Fleet Minimap ではそれぞれ `Ephemeral` / `Branch-backed` / unknown presentation を表示する。accessible name は form を明示し、provider identity/color とは直交させる。色は Operator Design System tokens の既存契約を維持する。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無いので、titlebar、Window List、Fleet Minimap での表示は当てはまらない。語彙を worktree-form にそろえることと、accessible name で form を示すことは有効。削除せず明記して残す）
- **FR-008d — Predicate integrity**: presentation classification は active session の worktree path と Git worktree branch presence から導出し、`LaunchConfig.is_ephemeral`、`GWT_SESSION_KIND`、lane file を projection input として再導入しない。classification、cleanup、prune の挙動は変更しない。
- **FR-008e — Superseded invariant mapping**: 旧 FR-016 の wire/unknown invariant は FR-008a/b、旧 FR-019 の provider/style orthogonality と FR-020 の surface coverage は FR-008c、旧 FR-021 の contract/visual gate は AC-008〜AC-011 に吸収する。旧 Curate/Execute action-lane requirements は復活させない。

### Stage E — deprecated Intake launch surface removal（2026-08-29 Amendment、#3571）

- **FR-010 — Entry-point removal**: The command rail, command palette, empty-canvas actions, and Add Window presets must expose no Intake launch entry. The remaining Workspace and surface-window actions keep their current behavior.（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。command palette も作らない（#7007 項目36）。Intake の入口を、今あるどの画面にも置かないことは有効）
- **FR-011 — Transport and handler removal**: `intake-session`, `open_intake_session`, and their frontend/backend dispatch handlers must be removed. A legacy `open_intake_session` payload must be rejected as an unknown frontend event and must not reach launch materialization.
- **FR-012 — Wizard cleanup**: Intake-specific Launch Wizard mode, pending state, copy, and tests must be removed. Generic Issue registration/advisory capabilities in normal Execution launch flows remain unchanged.
- **FR-013 — Worktree boundary**: The removed Intake route must no longer create `.intake-*` paths. Generic structural ephemeral-worktree support, cleanup safety, and the compatibility filesystem prefix remain unchanged under the existing AC-005 contract.
- **FR-014 — 残した ephemeral worktree の見直し**: 起動時の掃除で、未追跡または ignore されたファイルを理由に残した worktree は、そのファイルと `HEAD` が変わらない間、次の起動で git に聞かずに残す。どちらかが変わったら、また調べる。覚えた理由で worktree を消すことは無く、消す前には必ず今の状態を調べる。残した worktree は、初めての時だけ 1 つずつ記録し、その後は数だけを記録する。

## 受け入れ基準

- **AC-001**: intake セッション種別で起動しても Stop gate・code-edit guard・reduced skill set のいずれも発火しない（全セッション同一挙動）（原典 AC-1）。
- **AC-002**: owner 未リンクのセッションから issue.create / gwt-register-issue で Issue 登録が完了する（原典 AC-2）。
- **AC-003**: 登録テンプレート経由の新規 Issue が AC-N checkbox と auto-merge ラベルを持ち、Issue Monitor の適格判定を既定で通過する（opt-out 時は通過しない）（原典 AC-3）。（一部置き換え、2026-12-25 に明記：`auto-merge` ラベルを付ける部分と、ラベルで適格かどうかを決める部分は廃止済み（オーナー裁定 2026-12-15、裁定68。割当は PM が決める：2026-12-10）。`- [ ] AC-N:` の形の受け入れ条件を必須とする部分は有効。削除せず明記して残す）
- **AC-004**: `GWT_SESSION_KIND` / lane file への参照が非テストコードから 0 になる（grep 検証）（原典 AC-4）。
- **AC-005**: ephemeral worktree の作成・破棄（単発 Execution）が lane 機構なしで従来どおり動作する（原典 AC-5）。
- **AC-006**: intake 系テストは削除または全セッション共通挙動のテストへ書き換えられ、workspace 全体（fmt / clippy / doc / test / coverage）が GREEN（原典 AC-6）。
- **AC-007**: owner 未リンクのセッションで読み取り・検証・実装コマンド（`gh issue list`、`$GWT_BIN` 経由の JSON envelope、ループ付き read-only コマンド、worktree 外の agent メモリ書き込みを含む）が workflow-policy にブロックされない（2026-07-31 の誤ブロック計 6 件が再現ケース）（原典 AC-7）。
- **AC-008**: Legacy persistence roundtrip — `lane_kind: intake` / `execution` / `unknown` を含む既存 workspace state を読み込むと対応する worktree forms になり、再 serialization でも legacy field/value が維持される（2026-08-05 Amendment、原典 AC-8）。
- **AC-009**: Worktree-form presentation — legacy wire payload を受けた titlebar / Window List / Fleet Minimap が worktree-form labels、semantic DOM attributes、accessible names、minimap symbols を一貫して表示し、user-facing copy に Intake / Execution lane を出さない（原典 AC-9）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。確かめる場所は、いま worktree の形を出している画面と読む。Intake / Execution lane の語を出さないことは有効）
- **AC-010**: Vocabulary boundary — production の Rust/frontend/DOM/CSS から obsolete `WindowLaneKind`、lane helper、lane badge/data selector を除去する。legacy `lane_kind` と legacy values は serde/frontend adapter と compatibility tests の境界だけで許可する（原典 AC-10）。
- **AC-011**: Visual verification — fresh isolated browser-check で desktop 1440×900、narrow 720×900、および最小幅 Agent window を確認し、titlebar、Window List、Fleet Minimap、unknown form、dark/light theme に overflow・欠落・旧語彙がない（原典 AC-11）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。「Agent window」「titlebar」「Window List」「Fleet Minimap」は当てはまらない。はみ出し、欠け、古い語が無いことは有効）
- **AC-012**: No GUI entry — The rail, palette, empty canvas, and Add Window surfaces contain no Intake action or `intake-session` command（2026-08-29 Amendment、原典 AC-12）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。command palette も作らない（#7007 項目36）。FR-010 の注記のとおりに読む）
- **AC-013**: No executable route — Frontend production code emits no `open_intake_session`; backend deserialization rejects that legacy event; runtime dispatch has no matching handler（原典 AC-13）。
- **AC-014**: No obsolete wizard state — Production frontend and Rust source contain no Intake-specific wizard mode, pending opener, or superseded Phase 3/4 comments（原典 AC-14）。
- **AC-015**: Regression contracts — frontend contract tests, embedded-web tests, protocol tests, and runtime tests assert the route's absence while preserving Workspace and generic Launch Wizard behavior（原典 AC-15）。
- **AC-016**: Ephemeral compatibility — existing generic ephemeral-worktree creation, classification, cleanup, and branch-backed `.intake-*` safety tests remain GREEN（原典 AC-16）。
- **AC-017**: Visual verification — a fresh isolated headed Chromium instance shows the updated rail and empty canvas in dark and light themes without layout regressions, console errors, or page errors（原典 AC-17）。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。「empty canvas」は当てはまらない。左の案内を確かめることは有効）
- **AC-018**: legacy workspace/wire compatibility、runtime classification、frontend contract、embedded asset wiring、Playwright coverage が自動テストで固定される（2026-08-05 Amendment の Success Criteria。元は ID なし、転記時に付番）。
- **AC-019**: frontend source の canonical presentation API と DOM/CSS が worktree-form 語彙になり、旧 action-lane meaning は adapter 外へ漏れない（2026-08-05 Amendment の Success Criteria。元は ID なし、転記時に付番）。
- **AC-020**: browser-check の user verification result が記録されるまで Ready PR gate を開かない（2026-08-05 Amendment の Success Criteria。元は ID なし、転記時に付番）。
- **AC-021**: 未追跡または ignore されたファイルがある ephemeral worktree は、2 回目の起動では git を起動せずに残る。そのファイルが無くなると調べ直され、失う物が無ければ片付く。追跡しているファイルだけが変わった worktree は、毎回調べる。（FR-014）（検証方法：git の起動の数を数える自動テスト）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- autonomous-work-model（#3214、Issue/Execution 概念モデルの正本）

その他の参照（front matter の depends_on には入れない）：managed-hooks-v2（#3248、lane-first 前提の撤回を共有する contract dependency）、#3393（未転記。gate 設計の正本）、#3384（Stage C の dependent-follow-up）、#3410（Inspection 全廃、独立 fix）、#3273（未転記。FR-005 の読み替え条件）。

原典の Owner Bundle：#3356 / #3379 は bundled-required（Stage A/B で解消、個別修正しない）、#3380 は reference-only（廃止根拠、本 SPEC delivery でクローズ）、#3371 / #3383 は reference-only（ephemeral worktree の独立バグ、lane 廃止後も有効）、#1921 / #1974 は dependent-follow-up（Stage C に従属：#1921 FR-129 の session-kind 永続化除去、#1974 FR-063/066 の origin_session_kind 改称）。

## 変更履歴

- v5 r1（2026-12-27、#8153）：意味変更。FR-009 の「hook では強制しない」を、リポジトリが求めた時の例外つきに直した（オーナーの求め 2026-12-27、spec-management FR-049）。
- v1（2026-12-04、#8148）：Issue #3245 から転記。受け入れ基準 AC-1〜AC-17 へ AC 番号を対応づけた。実装順序（#3393 の binding gate 削除・Stop 鎖再設計が先行し、Stage A はその直後が最小コンフリクト。Stage A/B/C は同一 PR でも段階 PR でもよい）は設計上の記録として原典に残る。本 SPEC は hooks/lane 機構の削除を含むため原典で auto-merge を付与しない運用だった。
- v2 r1（2026-12-08、#8149）：原典（Issue #3245 のコメント 5454358837）と箇条単位で照合した。原典にあって本ファイルに無かった 2026-08-05 Amendment の Success Criteria 3 件を AC-018〜AC-020 として原文のまま追加し、同 Amendment の Edge Cases のうち落ちていた 3 項目を振る舞いに原文で追記した。差し替え 0 件、追加 3 件。
- v3 r1（2026-12-25、#8149）：意味変更。`auto-merge` ラベルの廃止（裁定68）に合わせ、FR-006・AC-003 に一部の置き換えを明記した。文面は変えていない。
- v4 r1（2026-12-25、#7007）：意味変更。無くなった titlebar・Window List・Fleet Minimap・command palette・空のキャンバスを指す部分を、FR-008c・FR-010・AC-009・AC-011・AC-012・AC-017 に明記した。元の文面は変えていない。
- v6 r1（2026-12-27、#8121）：意味変更。残した ephemeral worktree を、起動のたびに調べ直さない規則を加えた（FR-014・AC-021）。数百個を残しているホストで、起動のたびに同じ答えを得るために 1 分以上かかっていたためである。
