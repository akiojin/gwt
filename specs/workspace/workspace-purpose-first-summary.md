---
id: workspace-purpose-first-summary
title: Work サマリーを PR タイトルから目的優先で表示する
area: workspace
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 3075
  - 9839
supersedes_issues:
  - 3075
---

# Work サマリーを PR タイトルから目的優先で表示する

> 転記注記: 原典は Issue #3075 の本文格納型 SPEC（spec=本文、tasks=本文、plan=コメント ID 4697340393。Issue 作成 2026-06-13、本文の最終更新 2026-07-28 時点の内容）。原典の題は「SPEC: Workspace 要約の目的第一化 — purpose（owner 由来・不変）と status（可変）の分離表示」。FR-001〜FR-006 は原典 ID を保持し、原典の文面で転記した。原典に ID 付きの受け入れ基準はないため、ユーザーシナリオ US-1〜US-4 の「受け入れ」を AC-001〜AC-004 へ、成功基準 4 項目を出現順に AC-005〜AC-008 へ対応づけた（原典の spec 節にチェック欄はない）。原典に非機能要件の節はないため「なし」と明記する。原典の tasks 節と plan は転記対象外とし、tasks 節の Delivery Status・Follow-up と 2026-07-28 のコメントが記す、spec 節の文面に現れない事項だけを差異注記として記録する。状態注記: PR #3082（FR-001〜FR-005）と PR #3086（FR-006）で develop へ配信され、Issue は 2026-06-20 に completed で close された。

## 目的と対象範囲

gwt GUI の Workspace 一覧（rail）と detail は、各 Work が「何の作業か」を即座に判別できる必要がある。しかし現状の Work `summary` は Board 投稿本文がそのまま last-write で入るため（`crates/gwt-core/src/workspace_projection/persistence.rs:1878` 付近、`crates/gwt-core/src/workspace_projection/work_items.rs:299` 付近）、要約が「ある時点の状態報告」（例: 「PR #3007 をマージ完了」）になり、「何のための作業か」を答えない。結果として一覧を見てもどの Workspace で何をしていたか分からない。

本 SPEC は、この情報設計を「目的第一」に再定義する。手段（AI 要約か否か）ではなく、要約が答えるべき問いの構造を定める。

## 対象外

- Issue #3065 のデータ汚染修正（resume の owner/title 複製）。既に commit 80d363549 で修正済み・develop 取込済みで、次リリース配信で解消する。本 SPEC は情報設計の再定義に限定する。
- session transcript を入力にした要約。
- 状態のリアルタイム増分 AI 更新。

## 用語

- **Work purpose（目的）**: その Work が「何のための作業か」を表す identity。owner（SPEC/Issue）のゴール由来で、作業中ほぼ不変。一覧で Work を見分ける第一の軸。
- **Work status（状態）**: 「今どこまで進み、次に何をするか」を表す可変情報。既存の `current_focus`（現在地）と `next_action`（次の一手）に対応する。
- **owner**: Work を所有する SPEC または Issue。purpose の決定的な源泉。
- **rail**: Workspace 一覧サイドバー。**detail**: 個別 Workspace を開いた詳細ペイン。

## 振る舞い

- **US-1: 一覧で目的が分かる**: 作業者として、Workspace 一覧を見たとき、各 Work が「何の作業か（目的）」で見分けられたい。状態文や skill 名ではなく目的が一覧の主ラベルであってほしい。
- **US-2: owner と食い違わない**: 作業者として、表示される目的が owner と食い違わないでほしい（owner=SPEC-2359 なのに本文=SPEC-1942 のような混線が起きない）。
- **US-3: 開くと現在地と次が分離して読める**: 作業者として、Workspace を開いたとき、目的（不変）を見出しに、その下に「現在地」と「次の一手」が分離して読めることで、再開・把握ができてほしい。
- **US-4: AI 未設定でも目的が出る**: 作業者として、AI provider 未設定でも目的（owner 由来）が表示されてほしい。

各ユーザーシナリオの「受け入れ」は、受け入れ基準 AC-001〜AC-004 に転記した。

## 機能要件

- **FR-001**: 一覧（rail）と detail の**主見出し**は Work purpose（「何の作業が動いていたか」）とし、ブランチ名はサブ表示に降格する。purpose の源泉は次の優先順で解決する: **PR title（認証時のみ・`gh pr list` を background で 1 呼び出しし branch→title を一括解決）→ title-summary（live agent → journal の agent_title_summary → 記録された非 identifier title）→ tip commit subject（`for-each-ref %(contents:subject)` を background で 1 spawn）→ branch**。状態文・skill 名・work-id・UUID・ブランチ名そのものは purpose 扱いしない（identifier 抑制）。owner は主見出しに使わず meta チップとして残す。git / network は hot path に載せず background-resolve + cache で解決し、offline / 未認証時は自動で次の源泉へフォールバックする（#2725 準拠）。
- **FR-002**: detail は purpose を**大見出し**に置き（FR-001）、その下に Status（current_focus=現在地 / next_action=次）と、降格した Latest update（Board body スナップショット）を**別レイヤー**で表示する。purpose を body の重複セクションとして再掲しない。`summary` 1 フィールドに目的と状態を混在させない。
- **FR-003**: データモデルで purpose（identity・安定）と status（current_focus/next_action・可変）を分離し、Board body の last-write が purpose を汚染しない構造にする。
- **FR-004**: purpose は per-work に owner から解決し、他 Work の owner/title が混入しない（#3065 の汚染と独立して、設計として食い違いを防ぐ）。
- **FR-005**: coordination_guidance / board_reminder を改定し、agent に「summary に状態を手書きする」のではなく purpose と status を分けて更新するよう誘導する。
- **FR-006**: （任意・補助 / follow-up）AI が有効な場合に限り、構造化メタ（commit subject + PR(cache) + Board 履歴 + owner title + branch/commit）から purpose 要約を 1 行へ磨いて差し替えてよい。入力は構造化メタのみとし session transcript は外部送信しない。生成は background、`summary_enabled` & `is_enabled()` の二重ガード、AI 無効/エラー時は FR-001 の commit/PR ベースにフォールバックする（フォールバック常時）。本 FR は別 PR に分離してよく、merge/release commit 等のノイズ改善はこの磨きで吸収する。
- **FR-007**: リポジトリに 1 つだけの共有の記録（今の Work の題、owner、要約、進み具合、次にすること）は、その Work の担当の言葉だけで書き換える。別の Work に割り当てられた担当の報告は、その担当と、その Work の履歴にだけ残す。記録が別の Work に移る時は、前の Work の進み具合も残さない。記録の言葉で足りない所を補うのも、同じ Work の履歴だけにする。
- **FR-008**: 閉じた（Done か Discard の）Work の「いまの状態」には、閉じた時か、その後に報告された文を出す。それが無ければ、最後に記録した結果（`progress_summary`）を出す。閉じる前の一時的な文（検証の順番待ちなど）、それを集めて作った進み具合、始めた時の予定（`intent`）、閉じる前の「次にすること」は、いまの状態として出さず、同じ場所で次に始める Work にも渡さない。担当が止まった時の記録は、前の文の写しなので数えない。履歴の文は消さない。同じ課題の次の区切りへ渡す覚え書き（Completed slice handoff）の「次の受け入れ条件」だけは、そのために書かれた物なので、閉じる前の文でも渡す。閉じた記録が無い古い Work は、残っている文をそのまま出す。

差異注記（FR-006 配信後の優先順。原典 tasks 節の Delivery Status）: FR-006 の AI 磨き（PR #3086）の配信後、優先順は「PR title → title-summary → **AI 磨き** → raw commit subject → branch」。AI 無効が既定で回帰なし。

差異注記（2026-06-17 Follow-up。原典 tasks 節と plan の Follow-up。spec 節の FR には反映されていない）: (1) External fallback noise suppression — external source lookup に既存 `is_summary_noise` を適用し、declared purpose は保持しつつ Merge/release/deps 系候補を `work_summary` に入れない（T-FU-007）。(2) Workspace detail progress summary — Workspace detail が目的だけでなく「これまで何をしていたか」の累積詳細を読めるようにする。表示時 AI 生成ではなく、作業中 Agent が `workspace.update` で保存した `progress_summary` を正本にする。既存 `summary` は Latest update/status snapshot として後方互換維持し、Board body 由来 `summary` で上書きされない（T-FU-009／T-FU-010）。

差異注記（2026-06-15 Follow-up「Workspace branch fallback / merged cleanup visibility」。原典 tasks 節。spec 節の FR には反映されていない）: 画像確認で、title-summary が無い historical Workspace について以下の回帰が見つかった。 (1) branch を主見出し fallback として表示した場合に、subtitle/meta の branch 名が省略される。 (2) Git 上は `origin/develop` へ merge 済みの `work/*` Workspace が `Merged` / derived `Done` / `Clean Up` を表示しない。 (3) cleanup button 自体は `merged_into_base && branch` で既に実装済みなので、根本対応は branch-only / backfilled / grouped Workspace row へ merge-scan 結果を確実に投影すること。 対応の記録: `workspace-kanban-surface.js` を最小修正し、branch fallback row でも branch subtitle/meta を常に表示する。（T-FU-002）merge scan / projection 適用を表示 row と同じ branch universe に揃え、branch-only/backfilled/grouped row へ `merged_into_base` を投影する。（T-FU-004）

差異注記（2026-06-17 Follow-up「Workspace detail progress summary / linked context layout」の残り。原典 tasks 節）: `board_reminder` に progress summary missing/stale の非ブロック通知 tests を追加し、Stop が block しないことを確認する。（T-FU-011）`RemindersState` と `board_reminder` に progress summary reminder を実装し、SessionStart/UserPromptSubmit/Stop で additionalContext/systemMessage を出す。（T-FU-012）Workspace detail layout を Progress Summary / Current State / Agents & Sessions / Linked Work / Lifecycle / Context に再構成し、Board chip から既存 Board focus へ遷移できるようにする。（T-FU-014）検証記録（2026-06-19）の末尾: Legacy Work rows without explicit `progress_summary` are deterministically backfilled from existing persisted event `summary`/`intent`/`next_action`/`title` data; explicit `progress_summary` remains authoritative.

差異注記（2026-07-28 仕様継承メモ。Issue #3075 のコメント ID 5100941053）: 「FR-001 / FR-006 と 2026-06-17 Follow-up が定める work purpose の解決規則は、現時点でも corpus 内で唯一の正本」であり、SPEC #3214 FR-037 の Execution サーフェス再編にあたり、purpose の解決優先順・identifier 抑制・noise 抑制・非機能（git / network を hot path に載せず background-resolve + cache。offline / 未認証時は自動フォールバック）・`progress_summary` の正本性を、Execution サーフェス側の要件として明示的に引き継ぐよう求めている。

## 受け入れ基準

- **AC-001**: Given owner=SPEC/Issue を持つ Work、When 一覧を表示、Then 行の主ラベルは owner のゴール由来の目的であり、「gwt-manage-pr」のような skill 名や「PR をマージ完了」のような状態文ではない。（検証方法：原典 US-1 の受け入れ）
- **AC-002**: Given owner を持つ Work、When 目的を表示、Then 目的は当該 Work の owner から per-work に解決され、他 Work の identity が混入しない。（検証方法：原典 US-2 の受け入れ）
- **AC-003**: Given 進行中の Work、When detail を開く、Then 目的が見出し、`current_focus` が現在地、`next_action` が次として別レイヤーで表示され、1 つの要約文に混ざっていない。（検証方法：原典 US-3 の受け入れ）
- **AC-004**: Given AI 無効（`AISettings.is_enabled()==false`）、When 一覧/detail を表示、Then 目的は owner title から表示され、owner が無い Work は作業者が宣言した purpose を表示する。（検証方法：原典 US-4 の受け入れ）
- **AC-005**: 一覧（rail）の全 Workspace で「何の作業が動いていたか」が主見出しで即座に分かる（purpose 未記録の historical Workspace でも PR title / tip commit subject で作業内容が出る）。（検証方法：原典 成功基準 1 項目め）
- **AC-006**: Workspace をクリックした detail でも主見出しが目的になり、ブランチ名はサブ表示で、rail と一貫する。（検証方法：原典 成功基準 2 項目め）
- **AC-007**: AI 設定の有無に関わらず目的が表示される（PR title / commit subject ベース。AI は任意の磨きに限定）。（検証方法：原典 成功基準 3 項目め）
- **AC-008**: 表示される目的が状態文・skill 名・work-id・branch そのものにならない。（検証方法：原典 成功基準 4 項目め）
- **AC-009**: Given 課題の Work の担当が進み具合を報告している、When 課題の無い新しい Work を始め、前の担当が報告を続ける、Then 新しい Work の「Now」「Next」にも履歴にも、前の Work の文が出ない。前の Work の側には残る。（検証方法：Rust unit）（FR-007）
- **AC-010**: Given 「待っている」という要約を書いた Work を完了にした、When 一覧と詳細を見る、または同じ場所で次の Work を始める、Then その要約は「いまの状態」に出ず、完了した Work には記録した結果が出る。前の文は履歴に残る。（検証方法：Rust unit）（FR-008、Issue #9839）

## 非機能要件

なし（原典に非機能要件の節はない。hot path に git / network を載せない契約は FR-001 に含まれる）。

## 依存仕様

なし。原典の Related Artifacts（front matter の depends_on には入れない）:

- SPEC-2359（Workspace / Start Work — 現在作業 Projection）: purpose/status の表示はこの Projection 上に乗る。
- Issue #3065（resume の owner/title 複製バグ、修正済み・未配信）: 画像の食い違いの原因 1。
- SPEC-3063（workspace_projection の責務分割と Workspace 語彙整理）: データモデル分離と実装面で重なる可能性。
- 参考実装: `crates/gwt-config/src/ai_settings.rs`（`summary_enabled` 予約・未実装）、`crates/gwt-ai/src/branch_suggest.rs`（AI 補助生成の手本）、`crates/gwt/web/workspace-kanban-surface.js`（rail/detail 表示）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3075 から転記。ユーザーストーリーの受け入れ・成功基準へ AC 番号を付番した。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3075 の本文）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-006、AC-001〜AC-008、目的と対象範囲・対象外・用語・振る舞い・依存仕様。FR-004〜FR-006 には原典の FR ではなく Follow-up 風の内容が入っていた）。
- v2 r2（2026-12-09、#8149）：原典（Issue #3075 の本文）と箇条単位で照合した。FR-001〜FR-006、AC-001〜AC-008 は原典と同文で変更なし。原典 tasks 節の Follow-up のうち差異注記に無かった 2 件（2026-06-15 の branch fallback の副題表示と merge 済み Workspace の `Merged`／`Clean Up` 表示、2026-06-17 の progress summary の reminder・detail layout の再構成・legacy 行の backfill）を、原典の文面で差異注記に足した。ID つきの行の差し替え 0 件、追加 0 件。
- v3 r1（2026-12-29、#7007）：意味変更。共有の記録に、別の Work の担当の言葉を書かないようにした（FR-007、AC-009）。課題の無い担当の会話の「Now」に、関係の無い課題の進み具合が出ていた。
- v4 r1（2026-12-31、#9839）：意味変更。完了した Work の「いまの状態」に、完了より前の一時的な要約を出さず、次の Work にも渡さないようにした（FR-008、AC-010）。
