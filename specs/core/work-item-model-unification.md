---
id: work-item-model-unification
title: 作業アイテムモデル統一 — 本文による SPEC/Issue 判定と Execute/Curate 入口一本化
area: core
version: 6
revision: 1
status: current
depends_on:
  - intake-lane-removal
issues:
  - 8632
  - 3273
supersedes_issues:
  - 3273
  - 3266
---

# 作業アイテムモデル統一 — 本文による SPEC/Issue 判定と Execute/Curate 入口一本化

> 転記注記: 原典は Issue #3273 の本文格納型 SPEC（`artifact:spec`、本文に Current Baseline（2026-08-07）を含む。data-model／plan／quickstart／research はコメント側の別 artifact で、data-model は設計節へ要約、plan／research／quickstart／tasks は転記対象外）。FR-001〜FR-012 は原典 ID を保持し、受け入れシナリオ AS-1〜AS-8 を AC-001〜AC-008 へ、成功基準 6 項目を AC-009〜AC-014 へ対応づけた。原典に非機能要件の節はないため「なし」と明記する。状態注記: Issue は open。入口一本化の主要部は PR #3279 で配信済みで、2026-07-28 の検証コメント（FR-003／FR-005／FR-006／FR-010／FR-011 が develop v9.69.1 で未達のため close 不可）と同日のスコープ確定（残スコープを FR-011 に限定）、2026-08-06／08-07 の PM 監査（task 全件完了・実装残件なし、残るのは FR-011 の alias 撤去と最終検証）により、現行の実効要件は FR-011 のみであることを原典の Current Baseline と合わせて記録する。

## 目的と対象範囲

Execute レーンの入口が gwt-build-spec と gwt-fix-issue の 2 本に分かれており、どちらを使うべきか分かりにくいというユーザーフィードバックから、gwt-discussion（4 方面並列調査と完全性監査）で現状を精査した。

調査で確定した事実:

- gwt-fix-issue は既に実装本体を gwt-build-spec の Standalone mode へ委譲する設計で、実体は root cause 調査ゲート・Spec Status 分類・closure comment のラッパーである。TDD 規則・gwt-verify・gwt-manage-pr の PR ゲートは両者で完全に共通
- 本質的に残る差分は 3 点のみ（完了記録先、入口の調査ゲート、Stop-block の有無）
- SPEC と plain Issue の区別は gwt-spec ラベルから導出され、コード上は LinkedIssueKind として 5 系統の表面分岐（起動プロンプト・branch prefix・owner gate・Bridge 2 ビュー・deep fetch）を生んでいる
- gwt-spec ラベル判定は 5 箇所に重複実装され、1 箇所のみ case-insensitive という潜在不整合がある
- 検索層は既に ChromaDB のセマンティック検索で SPEC と Issue を統合済みであり、区別は scope フィルタ（タグ相当）のみ
- Issue Monitor の inbox は非永続（毎ポーリング再構築）で、プロンプトとブランチは起動時に再生成されるため、統一によるキュー互換問題は存在しない
- branch prefix（work/issue-N と feature/spec-N）を parse する production コードは存在せず、GitHub workflows も prefix 非依存

結論として、SPEC と Issue は本質的に同一の作業アイテム（GitHub Issue）であり、残すべき区別は「設計成果物を要するか」という状態のみである。区別を「2 つの種別」から「1 つの Issue の状態」へ再定義し、入口・プロンプト・ブランチ・ビューの表面分岐を全廃する。

## 対象外

- issue.spec.* JSON operation の名称変更（動作と API は維持）
- 検索 scope（specs・issues）の再編（検索は既に統合済み）
- 既存ブランチと worktree の rename・migration
- gwtd の build verb と skill-state ファイル名（build-spec.json）の改称
- lane 機構の撤去そのもの（2026-07-31 改訂: 行動レーンはユーザー裁定 2026-07-28/29 で廃止済み。撤去の owner は #3245「Intake レーン廃止」であり、lane 視覚識別 FR は supersede 済みで維持しない）

## 用語

- 作業アイテム（Work Item）: すべての作業単位。実体は GitHub Issue
- 設計要否の判定には Issue 本文先頭の SPEC ヘッダーを使う。
- 段階的成果物: spec・plan・tasks セクション。設計が必要な Issue にのみ添付される
- gwt-execute: Execute レーンの統一入口スキル
- design-gated mode: SPEC ヘッダー付き Issue の実行モード。plan と tasks の完備が実装の前提
- direct mode: SPEC ヘッダー無し Issue の実行モード。root cause 証明と closure comment の規律を維持
- standalone mode: Issue に紐づかないタスク直接実行モード（現行を維持）

## 振る舞い

US-1: Execute レーンの利用者（人間・エージェント・Issue Monitor）は、作業の種別を意識せず単一の入口で作業を開始できる。具体的な受け入れシナリオは受け入れ基準 AC-001〜AC-008 のとおり。

Edge Cases（原典）:

- Existing feature/spec-N branches and worktrees must remain usable and must not be renamed automatically.
- Existing serialized linked_issue_kind values of spec and issue must continue to deserialize during the transition.
- Classify SPEC Issues by the leading body header, regardless of labels.
- A SPEC Issue without complete plan/tasks artifacts must be blocked before implementation and routed to gwt-plan-spec.
- Older Issue Monitor payloads without launch_plan must fall back to the same unified branch and prompt as backend-generated payloads.
- Legacy prompts ($gwt-build-spec SPEC-N and $gwt-fix-issue #N) must route through aliases during the transition instead of failing abruptly.

## 機能要件

- **FR-001**: Execute レーンの統一入口スキル gwt-execute を提供し、owner Issue のSPEC ヘッダーと成果物状態から design-gated・direct・standalone の 3 mode を自動導出しなければならない
  - 廃止済み（裁定69） Execute レーンの統一入口スキル gwt-execute を提供し、owner Issue の設計要タグと成果物状態から design-gated・direct・standalone の 3 mode を自動導出しなければならない
- **FR-002**: 起動プロンプト生成は単一形式「$gwt-execute #N」に統一し、種別による分岐（issue_monitor_launch_prompt の kind match と web 側 issue-monitor-surface.js の二重定義）を削除しなければならない
- **FR-003**: SPEC-N という別名参照体系を廃止し、owner_label・Board 表示・起動プロンプトの参照を #N に統一しなければならない（過去文書・履歴の既存言及は残置する）
- **FR-004**: 新規起動のブランチ名は一律 work/issue-N とし、LinkedIssueKind による prefix 分岐を削除しなければならない。既存ブランチと worktree の rename は行わない
- **FR-005**: LinkedIssueKind の表面分岐を全廃しなければならない。wire と persist の互換のため serde 値 spec・issue の受理は維持し、挙動のみ統一する
- **FR-006**: Issue ストアの設計要否は本文先頭の現行または旧 SPEC ヘッダーで判定する。ラベルを読み書きしない。
  - 廃止済み（裁定69） gwt-spec タグ判定を単一ヘルパーに集約し、大文字小文字の扱いを case-insensitive に統一しなければならない
- **FR-007**: workflow-policy の owner gate は「SPEC ヘッダー有り かつ plan・tasks いずれかが未完なら実装ブロック」として再定義し、拒否メッセージの案内先を統一入口に更新しなければならない（intake から到達不能な gwt-fix-issue 案内の摩擦を解消する）
  - 廃止済み（裁定69） workflow-policy の owner gate は「設計要タグ有り かつ plan・tasks いずれかが未完なら実装ブロック」として再定義し、拒否メッセージの案内先を統一入口に更新しなければならない（intake から到達不能な gwt-fix-issue 案内の摩擦を解消する）
- **FR-008**: Knowledge Bridge は `Issue` を唯一の可視入口とする単一ビューに統合し、is_spec_entry による 2 ビュー分割と独立した `SPEC` カードを廃止しなければならない。persist 互換の WindowPreset::Spec は読み込み可能なまま `Issue` 画面へ転送し、`Issue` 自体を削除または `Work Items` へ改名してはならない
  - 廃止済み（裁定69） Knowledge Bridge は `Issue` を唯一の可視入口とする単一ビューとタグフィルタに統合し、is_spec_entry による 2 ビュー分割と独立した `SPEC` カードを廃止しなければならない。persist 互換の WindowPreset::Spec は読み込み可能なまま `Issue` 画面へ転送し、`Issue` 自体を削除または `Work Items` へ改名してはならない
- **FR-009**: Curate レーンの登録入口を gwt-register-issue に一本化し、gwt-register-spec の安全な create から edit への roundtrip 機能を設計成果物付き登録モードとして吸収しなければならない
- **FR-010**: 統一入口の lifecycle と Stop-block gate は単一系統に統一し、SPEC-1935 FR-014s（gwt-fix-issue の Stop-block 禁止）を supersede しなければならない（SPEC-3248 FR-034 の方向と整合）
- **FR-011**: 旧スキル名（gwt-build-spec・gwt-fix-issue・gwt-register-spec）は 1 リリースサイクルの間 alias 転送スキルとして維持し、その後削除しなければならない
- **FR-012**: AGENTS.md・README 2 種・関連スキルの routing 記述・parity と managed_assets と issue_monitor と Playwright のテスト群を統一後の名称と挙動に全面更新しなければならない

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

\#7007 の課題の状態語彙（項目150）を、状態語彙の正本として統合する。項目150が未決として残した未着手の扱いは項目167で解消済みであり、解消後の形で取り込んだ（表示側の確定は specs/gui/issue-window-sole-work-surface.md の FR-038 が持つ）。立て直しの実行主体は項目219の確定（Monitor）で読み替えた（項目219はバッチ B11 で specs/monitor/issue-auto-improve-monitor.md の FR-175 へ統合済み）。状態語彙と入口名称「対応待ち」との関係は、意味変更表 D5 としてバッチ B30 で確定した（FR-017・AC-019。変更履歴 v2 r1 を参照）。

- **FR-013**: 課題の状態語彙は6種に統一する：開始待ち／実行中／入力待ち／詰まっている／エラー／完了。課題の一覧・詳細の状態表示（集計・フィルタ・バッジ・理由の併記）はこの6種に揃える。項目137の「語彙を統一する」は本項目で確定形にする（#7007 項目150）（一部置き換え、2026-12-26 に明記：一覧の見出しは「Needs you」「Error」「Stuck」「Running」「Queued」「Not queued」「Finished」に分ける。順番待ちに入れていないタスクは「開始待ち」に含めない。後継は specs/gui/issue-window-sole-work-surface.md の FR-046・FR-062。削除せず明記して残す）
- **FR-014**: 理由のない停止は状態として存在させない。課題が未完のままセッションが切れた場合は、状態ではなく異常として扱い、PM が検知する（PM の標準の振る舞いとする）。立て直しの実行主体は Monitor とする（項目219による読み替え。検知と判断材料の用意は PM、起動・立て直しの実行は Monitor）（#7007 項目150）
- **FR-015**: 「詰まっている」は、進めない理由が分かっていて、その理由が解ければ再開できる状態とする。理由は分類と自由記述の両方を必須とする。分類は、依存待ち／判断待ち／情報待ち／環境待ち／競合待ち／外部待ち の6種とする（#7007 項目150）
  - 6種の意味は、先に要るもので分ける。依存は別の課題の完了、判断は人か PM の判断、情報は答え・記録・計測の結果などの事実、環境は道具・権限・公開・別の端末、競合は同じファイルや課題を持つほかの担当、外部はプロジェクトの外の相手である。
  - 担当が進めないことを知らせる投稿（Board の `blocked`）は、本文に「待ちの種類」の行を必ず書く。無い投稿と、6種に無い種類の投稿は受け付けず、書き方を返す。`execution.blocked` は `waits_for` で種類を渡せる。渡さないときは、できない検証を挙げていれば環境待ち、ほかは判断待ちとする。gwt が代わりに投稿するものにも種類を書く。
  - スケジューラーの状態からは次のとおり決める。前の課題待ちは依存、ほかの gwt が持っているものは競合、計測の待ちは情報、公開の後の確認の待ちは環境、人へ渡したもの（人が止めたものを含む）は判断とする。失敗（エラー）と順番待ち（開始待ち）には付けない。
  - 種類を書く決まりより前の投稿は、種類を「不明」のまま扱い、推測しない。
- **FR-016**: 「未着手」という区分は状態語彙に含めない。待ち行列にもセッションにも入っていない課題は「開始待ち」に含める（項目167による未決の解消後の形）（#7007 項目150）（一部置き換え、2026-12-26 に明記：一覧の見出しは「Needs you」「Error」「Stuck」「Running」「Queued」「Not queued」「Finished」に分ける。順番待ちに入れていないタスクは「開始待ち」に含めない。後継は specs/gui/issue-window-sole-work-surface.md の FR-046・FR-062。削除せず明記して残す）
- **FR-017**: 「対応待ち」は状態語彙ではなく、利用者への入口の名称とする。対応待ちが束ねるのは、判断待ち（判断キューに登録され本人の判断を待つもの）と、人あての入力待ち（セッションが生きていて利用者の応答を待つもの）とする。状態としては、判断待ちは「詰まっている（理由分類：判断待ち）」にあり、判断キュー経由の応答待ちは「入力待ち」に数えない（項目235）。PM あての入力待ちは対応待ちに含めない。状態語彙（FR-013 の6種）が作業の状態の正本であり、対応待ちはその上に置く入口の分類である（#7007 項目150・223・235。意味変更表 D5 として確定。根拠はオーナー決定 2026-12-04 15:12「入口の名前」：判断待ちと人あての入力待ちの入口は「対応待ち」に一本化する）（一部置き換え、2026-12-26 に明記：一覧の見出しは「Needs you」「Error」「Stuck」「Running」「Queued」「Not queued」「Finished」に分ける。順番待ちに入れていないタスクは「開始待ち」に含めない。後継は specs/gui/issue-window-sole-work-surface.md の FR-046・FR-062。削除せず明記して残す）
- **FR-018**（状態は 1 か所で決める）: タスクの状態と、その理由と、次に動くのは誰かは、gwt の本体が 1 つの決まりで決める。画面、スマートフォン、左の案内、PM、コマンドは、その答えをそのまま出し、自分では決めない。（オーナーの発言 2026-12-27「止まった時に、理由をもとに適切な処理を流す感じ」、#9167）
  - 答えは次の 5 つとする。状態（`needs_you`・`error`・`running`・`stuck`・`queued`・`not_queued`・`finished`。画面の語は [[issue-window-sole-work-surface]] FR-061）、休み方（`stopped`＝だれかが止めたか、もう何も続きをしない、`waits`＝gwt が自分で続ける待ち、`idle`＝担当の手が空いている）、待ちの種類（FR-015 の 6 種）、理由の文、次に動くのは誰か（`person`・`pm`・`agent`・`gwt`・`others`）。
  - `needs_you`、`error`、`stuck` には、必ず理由がある。gwt が理由を記録していない時は、そのことを文で言う。
  - 決める材料は、順番の中の状態（queued、launched、needs_human など。この細かい状態は中の値として残す）、順番の中にいるか、担当の窓とその言葉、登録された判断、返事の無い `blocked` の投稿、止まってからの日数だけとする。`blocked` の投稿は、同じ担当が後から進み具合（`status`・`claim`・`handoff`・`decision`）を投稿したか、別の担当がそのタスクを始めたら、もう止まっている理由としない。gwt が自分で書く、番の終わりの投稿は数えない。担当がもういない時は、3 日以内の投稿だけを見る。Issue が閉じて順番から消えたタスクは、手元に残した Issue の記録で閉じたと分かれば、担当がいない限り `finished` とする。どちらの時も、投稿への依頼は返事があるまで開いたままにする。
  - 上から順に当てはまる物を選ぶ。(1) 担当が人の答えを待っているか、判断が登録されていれば `needs_you`。(2) 取り込み済みで、担当が何もしていなければ `finished`。閉じていて、担当がいない時も同じ。(3) 担当が働いていれば `running`。(4) 担当が開いたまま働いていない時は、人だけができる確かめが残っていれば `needs_you`、失敗していれば `error`、上限などを待っていれば `stuck`（`waits`）、進めないと投稿したままか、gwt があきらめていれば `stuck`、ほかは `running`（`idle`）。(5) 担当がいない時は、順番が持つ状態で決める。人か PM が止めた物は `stuck`（`stopped`）、失敗は `error`、待ちは `stuck`、順番の中なら `queued`、どれでもなければ `not_queued`。
  - 失敗とあきらめは、3 日以内の物か、このプロジェクトが自分で作業を始める時だけ、そのまま出す。ほかは `stuck`（`stopped`）とする（[[project-per-browser-tab]] FR-051）。
  - 担当とは、プロセスのある窓と、gwt が続きを約束して待っている窓のことである。プロセスの無い窓は記録であり、働いているとも、人を待っているとも数えない。 担当がいる時は、前に終了した担当の失敗を、今の状態や理由に使わない。たとえば、利用上限が戻るのを待つ担当がいれば、その待ちと再開の時刻を示す。
  - 画面へは、変わったタスクの分だけを送る。変わっていない時は何も送らず、このための定期の問い合わせは足さない。つなぎ直した画面には、全部のタスクの分をもう一度送る。コマンドでは `scheduler.status` の `inbox` の各行の `task` に出す。担当の窓が今どうなっているかを gwt が見られない時（gwt が閉じている、前の版の gwt が動いている、10 分より前にしか見ていない）は、働いているタスクを「順番の外」と言わないように、`task` を付けない。

## 受け入れ基準

- **AC-001**（原典 AS-1）: 本文先頭に SPEC ヘッダーを持ち plan・tasks が完備された Issue は、ラベルがなくても設計済みとしてタスク駆動で実装する。
  - 廃止済み（裁定69） Given gwt-spec タグ付きで plan と tasks が完備された Issue、when 「$gwt-execute #N」で起動する、then design-gated mode が自動選択され tasks 駆動の TDD 実装と進捗チェックボックス更新が行われる
- **AC-002**（原典 AS-2）: Given SPEC ヘッダー無しの Issue、when 「$gwt-execute #N」で起動する、then direct mode が自動選択され root cause 調査ゲートと Spec Status 分類を経て closure comment まで完了する
  - 廃止済み（裁定69） Given タグ無しの Issue、when 「$gwt-execute #N」で起動する、then direct mode が自動選択され root cause 調査ゲートと Spec Status 分類を経て closure comment まで完了する
- **AC-003**（原典 AS-3）: 本文先頭に SPEC ヘッダーを持つ Issue の plan または tasks が未完なら、実装をブロックして gwt-plan-spec に誘導する。
  - 廃止済み（裁定69） Given gwt-spec タグ付きだが plan または tasks が未完の Issue、when 実装を開始しようとする、then workflow-policy が実装をブロックし gwt-plan-spec への誘導を返す
- **AC-004**（原典 AS-4）: Given Issue Monitor の自律起動、when SPEC ヘッダーの有り・無しいずれの Issue を起動する、then 単一のプロンプト形式「$gwt-execute #N」とブランチ形式 work/issue-N が使われる
  - 廃止済み（裁定69） Given Issue Monitor の自律起動、when タグ有り・無しいずれの Issue を起動する、then 単一のプロンプト形式「$gwt-execute #N」とブランチ形式 work/issue-N が使われる
- **AC-005**（原典 AS-5）: Given 移行期間中に旧形式プロンプト（$gwt-build-spec SPEC-N または $gwt-fix-issue #N）を受けたエージェント、when スキルを解決する、then alias スキルが統一入口へ転送し同一動作となる（廃止、2026-12-27 に明記：移行の期間は終わり、昔の名前の転送用のスキルは配らず、残っていれば片付ける。FR-011）
- **AC-006**（原典 AS-6）: Given 新規作業の登録、when gwt-register-issue で登録する、then 常に Issue が作成され、設計が必要な場合のみ成果物添付とSPEC ヘッダーの記載が行われる（旧 gwt-register-spec の機能を吸収）
  - 廃止済み（裁定69） Given 新規作業の登録、when gwt-register-issue で登録する、then 常に Issue が作成され、設計が必要な場合のみ成果物添付と設計要タグ付与が行われる（旧 gwt-register-spec の機能を吸収）
- **AC-007**（原典 AS-7）: Add Window と Knowledge Bridge は Issue の一覧を共通の入口とし、SPEC ヘッダーを持つ Issue も同じ一覧に含める。
  - 廃止済み（裁定69） Given Add Window または Knowledge Bridge、when 作業アイテム一覧を開く、then `Issue` が唯一の可視入口として残り、`SPEC` の独立カードは表示されず、gwt-spec 付き Issue は同じ一覧内でタグ／フィルタにより識別される
- **AC-008**（原典 AS-8）: Given 既存の feature/spec-N ブランチと worktree、when 統一後のバイナリで操作する、then 既存ブランチはそのまま動作し rename は要求されない
- **AC-009**（原典 成功基準）: Execute レーンの入口が 1 つになり、利用者が SPEC か Issue かを判断せずに作業を開始できる
- **AC-010**（原典 成功基準）: SPEC ヘッダー付き Issue は plan と tasks が完備されるまで実装がブロックされ、設計先行の規律が維持される
  - 廃止済み（裁定69） 設計要タグ付き Issue は plan と tasks が完備されるまで実装がブロックされ、設計先行の規律が維持される
- **AC-011**（原典 成功基準）: SPEC ヘッダー無し Issue は root cause 証明と closure comment の規律が維持される
  - 廃止済み（裁定69） タグ無し Issue は root cause 証明と closure comment の規律が維持される
- **AC-012**（原典 成功基準）: Issue Monitor の自律起動がSPEC ヘッダーの有無に関わらず単一経路で成功する
  - 廃止済み（裁定69） Issue Monitor の自律起動がタグ有無に関わらず単一経路で成功する
- **AC-013**（原典 成功基準）: 既存 SPEC 資産（セクション構造と成果物）が引き続き読み書きできる
- **AC-014**（原典 成功基準）: 全テスト（Rust・frontend・Playwright・parity）が green で、clippy と fmt が clean

### #7007 設計項目からの統合（2026-12-05、バッチ B13）

- **AC-015**: 課題の一覧・詳細の状態表示（集計・フィルタ・バッジ・理由の併記）が6種の状態語彙（開始待ち／実行中／入力待ち／詰まっている／エラー／完了）に揃っている（検証方法：課題一覧と課題詳細の表示確認）（#7007 項目150）（一部置き換え、2026-12-27 に明記：一覧の見出しは「Needs you」「Error」「Stuck」「Running」「Queued」「Not queued」「Finished」に分け、詰まっている理由の 6 種の分類は変わらない。FR-013、specs/gui/issue-window-sole-work-surface.md の FR-046・FR-062）
- **AC-016**: 未完のままセッションが切れた課題が、状態としてではなく異常として扱われ、PM の検知と Monitor による立て直しにつながる（検証方法：セッション切断時の状態と立て直しの確認）（#7007 項目150）
- **AC-017**: 「詰まっている」の課題に理由の分類と自由記述の両方が必須で出ており、分類が6種（依存待ち／判断待ち／情報待ち／環境待ち／競合待ち／外部待ち）のいずれかである（検証方法：課題詳細の表示確認）（#7007 項目150）
- **AC-020**: `scheduler.status` の詰まっている行と、進めないと知らせた担当の表示に、6種のどれかと理由の文がある。種類の無い `blocked` の投稿は、6種を示して断られる。前の版の投稿は、種類が無いまま読める（検証方法：自動テスト）。（FR-015）
- **AC-018**: 「未着手」の区分が状態語彙に無く、待ち行列にもセッションにも入っていない課題が「開始待ち」として出る（検証方法：課題一覧の表示確認）（#7007 項目150・167）（一部置き換え、2026-12-26 に明記：一覧の見出しは「Needs you」「Error」「Stuck」「Running」「Queued」「Not queued」「Finished」に分ける。順番待ちに入れていないタスクは「開始待ち」に含めない。後継は specs/gui/issue-window-sole-work-surface.md の FR-046・FR-062。削除せず明記して残す）
- **AC-019**: 判断待ちの課題が状態表示では「詰まっている（判断待ち）」と出て、対応待ちの入口では判断待ちとして数えられ、「入力待ち」として二重に数えられない。人あての入力待ちが対応待ちに含まれ、PM あての入力待ちが含まれない（検証方法：課題の状態表示と対応待ちの入口の件数確認）（#7007 項目150・223・235。意味変更表 D5 として確定）
- **AC-021**: 順番の中のすべての状態と、担当と判断の有無のすべての組み合わせで、状態が FR-018 のとおりになる。状態を足すと、表に行を足すまで試験が通らない（検証方法：自動テスト）。（FR-018）
- **AC-022**: 同じ材料から、画面へ送る値と、`scheduler.status` の `task` の値が、全部のタスクで同じになる（検証方法：自動テスト）。（FR-018）
- **AC-023**: `needs_you`、`error`、`stuck` には、何が記録されていても、いなくても、理由の文がある（検証方法：自動テスト）。（FR-018）
- **AC-024**: 画面のコードは、順番の中の状態や窓の状態から、タスクの状態を作らない（検証方法：frontend unit）。（FR-018）
- **AC-025**: 画面がつなぎ直した時と、後から開いた時に、全部のタスクの今の状態が届く。担当の窓を gwt が見られない間、`scheduler.status` の行に `task` が付かない（検証方法：自動テスト）。（FR-018）

## 非機能要件

なし（原典に非機能要件の節はない）

## 依存仕様

- intake-lane-removal（#3245: Intake レーン廃止の owner。本 SPEC の入口一本化は lane-free モデルの上に実装する。#3245 FR-005 は本 SPEC FR-009 の一本化後は統一スキル 1 本に読み替え）
- skill-system-and-hooks（#1935: 本 SPEC はその FR-022（register と fix の 2 スキル分割）および FR-014s（gwt-fix-issue の Stop-block 禁止）を supersede する）
- managed-hooks-v2（#3248: Execution Control Record の entrypoint 2 値前提を、統一入口と設計状態の組へ再設計する（adjusts））
- autonomous-work-model（#3214: 概念モデルの定義 owner。所有境界（2026-07-31 確定）は、概念モデル定義は #3214、lane 機構撤去は #3245、登録・実行入口スキルの一本化の実装は本 SPEC、autonomous ゲートは #3200）
- Issue #3133（SPEC-1935 準拠の gwt-fix-issue prose 整合作業）は統一により不要化するため本 SPEC に吸収し close する
- session-kind-hooks-guidance（#3247）は superseded reference（2026-07-28 の superseding note で撤去決定済み）

## 設計

原典の data-model（コメント ID 4934464048）の要約: 作業アイテムは GitHub Issue そのものであり、永続化される区別は gwt-spec ラベル（設計要タグ）の有無のみ。LinkedIssueKind の serde 値（spec／issue）は wire／persist 互換のため受理を維持し、挙動分岐には使わない。起動時に生成されるプロンプト（`$gwt-execute #N`）とブランチ（work/issue-N）はタグ状態から導出され、永続化されない。

## 変更履歴

- 2026-12-04: Issue #3273 から転記（version 1, revision 1）
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B13 として、項目150 を統合し、FR-013〜FR-016・AC-015〜AC-018 を追記した。未着手の扱いは項目167による解消後の形で、立て直しの実行主体は項目219の確定（Monitor）で読み替えて取り込んだ。状態語彙と「対応待ち」との関係（意味変更表 D5）の確定はバッチ B30 で行う。対応表は specs/MIGRATION.md を参照。
- 束ね記録（2026-12-04、#8148 第32弾）: Issue #3266（gwt-register-spec の register.phase による spec 番号 bind 記述が実装と不一致）を本仕様へ束ねた。根拠は 2026-08-06 の PM duplicate audit（「Duplicate of #3273 FR-011 / transition alias retirement」）と 2026-08-07 のクローズコメント（「#3273 FR-011 へ統合します。本 Issue を重複として close します。これは修正済み宣言ではなく、完了は #3273 の FR-011 で追跡します」）で、クローズ理由は不採用ではなく重複による統合である。照合結果: #3266 に固有の FR／AC は無く、その修正候補（A: SKILL.md の手順を実装に合わせて訂正する／B: skill_state_runtime の Phase 分岐で owner_spec が placeholder 0 の場合に限り実番号への rebind を許可する）は、gwt-register-spec 自体が FR-011 の transition alias 撤去で消えるため引き継がず、根拠つきで本履歴に記録する。完了の追跡は FR-011（T-905 の legacy alias 削除と T-906 の全検証）が担う。
- v2 r1（2026-12-05）：意味変更（変換計画の別表 D5）。#7007 設計項目の変換バッチ B30 として、状態語彙と入口名称「対応待ち」の関係を確定した。FR-017・AC-019 を追加し、「対応待ち」は状態語彙ではなく入口の名称であり、判断待ち＋人あての入力待ちを束ねること、判断待ちの状態は「詰まっている（判断待ち）」であり「入力待ち」に数えないことを定義した。根拠はオーナー決定（2026-12-04 15:12、DECISIONS.md「入口の名前」）。課題画面側の追随は specs/gui/issue-window-sole-work-surface.md（v2）、判断キュー側の追随は specs/pm/decision-queue.md（v2）で行った。対応表は specs/MIGRATION.md を参照。
- v4 r1（2026-12-26、#8149）：意味変更。FR-015 に、6種の意味、担当の投稿での書き方、スケジューラーの状態からの決め方、前の投稿の扱いを足し、AC-020 を加えた。
- v5 r1（2026-12-26、#8149）：意味変更。状態の見出しの後継を明記した。文面は変えていない。
- v5 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、置き換えの印を付けた（AC-005、AC-015）。
- v6 r1（2026-12-31、#9167）：意味変更。タスクの状態と理由と次に動く人を、本体の 1 つの決まりで決めることにした（FR-018、AC-021〜AC-025）。それまでは、課題の一覧、タスクの画面、左の案内が別々に決めていて、同じタスクに違う状態が出ることがあり、PM とコマンドには細かい状態しか無かった。
