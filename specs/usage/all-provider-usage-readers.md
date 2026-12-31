---
id: all-provider-usage-readers
title: 全 provider の使用量 reader — usage source registry による provider 非依存の使用量取得と表示
area: usage
version: 4
revision: 1
status: current
depends_on:
  - provider-usage-and-rate-limits
issues:
  - 7347
supersedes_issues:
  - 7347
---

# 全 provider の使用量 reader — usage source registry による provider 非依存の使用量取得と表示

> 転記注記: 原典は Issue #7347 の本文格納型 SPEC（spec=本文、plan=コメント ID 6880208751）。原典の FR-001〜FR-007 と AC-1〜AC-7 をそのまま対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。本文の tasks 成果物は転記対象外（取得戦略の調査結果は設計節に記録）。状態注記: Issue は完了クローズ。本人の決定（2026-11-14、Decide「全 provider の使用量 reader（#3784 AC-6〜8）を仕様として追加しますか？」→「新しい SPEC にして実装する」）により独立 SPEC として扱われた。

## 目的と対象範囲

SPEC #2970（Provider Usage & Rate Limits）と Issue #3784（ステータスバー USAGE 表示の再設計）で、Codex と Claude Code の使用量取得と表示は着地済みである。ただし #2970 は Codex / Claude Code 以外の provider reader・backend enum・protocol field を明示的に Out of Scope とし、#3784 のコメントで追加された AC-6〜AC-8（全 Agent preset provider の reader と usage source registry）は未実装のまま #3784 が close された。Agent preset には Codex / Claude Code 以外にも Gemini CLI や Grok Build などがあり、それらを使う窓の使用量や上限の状況は現状では UI に一切現れない。上限に達して窓が止まっても、原因が使用量だと分からない。本仕様は、全 provider の使用量取得と表示を usage source registry で provider 非依存にすることを定める。

## 対象外

- 取得手段が調査で確定しない provider の実取得（v1 では n/a 表示に留める）
- 使用量に基づく自動の provider 切り替えや起動抑止（Monitor の配車制御は対象外）
- ミニゲージ／スパークラインなど #3784 の Notes にある追加表示案
- 使用量の履歴保存とグラフ化

## 用語

- **usage source**: 1 つの provider について、使用率・対象ウィンドウ（5h / 週次など）・リセット予定時刻を取得する部品。取得手段（API / CLI 出力 / ローカル集計）は source ごとに異なる
- **usage source registry**: usage source を provider ごとに登録し、列挙と取得を一元化する仕組み。表示側は registry だけを参照する
- **取得不能 provider**: Agent preset に存在するが、使用量を取得する手段がない、または取得に失敗した provider
- **n/a 表示**: 取得不能 provider を非表示にせず、使用量が不明であることを明示する表示

## 振る舞い

gwt の利用者は、Codex / Claude Code 以外の provider で動く窓も含めて、どの provider がいまどれだけ使用量を使い、いつ回復するのか、あるいは使用量が分からない provider がどれかを、ステータスバーと詳細 popover から一目で把握したい。

1. **全 preset provider の列挙**: Agent preset に Codex / Claude Code / Gemini CLI / Grok Build が定義されているとき、ステータスバーの USAGE 表示を開くと、4 つの provider がすべて識別ラベル付きで列挙される。
2. **取得不能 provider の明示**: ある provider の usage source が取得手段を持たない（または取得に失敗した）とき、USAGE 表示と popover でその provider は非表示にならず「n/a（未取得）」と表示され、tooltip に取得手段がないこと・上限が不明であることが説明される。
3. **provider 追加の影響範囲**: 新しい provider の usage source を registry に 1 件追加すると、表示側のコードを変更せずに新 provider が列挙・表示される。
4. **既存表示の非退行**: Codex / Claude Code の使用量が取得できるとき、registry 経由に切り替えた後でも使用率・対象ウィンドウ・リセット予定時刻・severity 色が切り替え前と同じ値で表示される。

## 機能要件

- **FR-001**: 使用量の取得は usage source registry を経由し、provider ごとの usage source を登録・列挙できる構造とする。
- **FR-002**: Agent preset に存在するすべての provider を registry から列挙し、USAGE 表示と popover の対象にする。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-003**: 使用量を取得できない provider は非表示にせず「n/a（未取得）」として表示し、取得手段がないこと・上限が不明であることを tooltip で説明する。
- **FR-004**: 表示側（ステータスバー / popover / Agents 統計）は registry の列挙結果だけに依存し、provider 名の分岐を持たない。新しい provider の追加は registry への usage source 追加だけで完結する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-005**: Codex / Claude Code の既存 reader は registry の usage source として移行し、取得値と表示（使用率・対象ウィンドウ・リセット予定時刻・severity 色）を変えない。
- **FR-006**: provider ごとの取得戦略（API / CLI 出力 / ローカル tokens 集計 / 取得不能）を調査し、結果を本 SPEC の plan に記録する。調査で取得手段が確定した provider だけを実取得の対象とし、それ以外は FR-003 の n/a 表示とする。
- **FR-007**: 使用量の取得失敗は、その provider の n/a 表示に留め、他の provider の取得と表示を妨げない。

## 受け入れ基準

- **AC-001**: Agent preset に存在するすべての provider が、USAGE 表示と popover に識別ラベル付きで列挙される（検証方法：registry の列挙と表示のテスト）。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-002**: 使用量を取得できない provider は「n/a（未取得）」として表示され、tooltip で取得手段がないこと・上限不明であることが説明される（検証方法：n/a 表示と tooltip のテスト）。
- **AC-003**: 新しい provider の追加は registry への usage source 追加だけで完結し、表示側コードの変更が不要であることがテストで固定されている（検証方法：検証用ダミー usage source を 1 件追加するだけのテスト）。
- **AC-004**: Codex / Claude Code の使用率・対象ウィンドウ・リセット予定時刻・severity 色が、registry 移行前と同じ値で表示される（検証方法：golden テストで直接呼び出しと完全一致）。
- **AC-005**: ある provider の取得失敗が、他の provider の取得と表示に影響しない（検証方法：panic する source を混ぜても他 source の行が正常に返るテスト）。
- **AC-006**: provider ごとの取得戦略の調査結果が plan に記録されている（検証方法：plan の調査表に全 provider の結論が埋まっていること。結果は設計節に転記）。
- **AC-007**: headed の dark / light 両テーマで、4 provider 以上の表示が破綻しない (visual)（検証方法：headed Chromium の目視確認と console / page error ゼロ）。
- **AC-008**: `cargo test -p gwt` の usage registry 関連テストが GREEN（provider 列挙・n/a 表示・既存値の非退行を含む）（検証方法：原典 成功基準。元は ID なし、転記時に付番）。
- **AC-009**: registry に検証用のダミー usage source を 1 件追加するだけのテストで、表示側のコード差分なしに新 provider が列挙されることが固定されている（検証方法：原典 成功基準。元は ID なし、転記時に付番）。
- **AC-010**: headed の dark / light 両テーマで、4 provider 以上の USAGE 表示と popover が破綻しないことを目視で確認できる（検証方法：原典 成功基準。元は ID なし、転記時に付番）。（読み替え、2026-12-25：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。「USAGE 表示と popover」は、実行環境の画面と読む）

## 非機能要件

なし。

## 依存仕様

- provider-usage-and-rate-limits（SPEC #2970。前身の Codex / Claude Code reader。本仕様はその reader を registry へ移行する）

## 設計

- 表示メタ（provider 名・短縮ラベル・取得方式）は `ProviderUsage` の行ではなく descriptor 一覧で運ぶ（アカウント行の無い provider も列挙できるため）。`UsageSnapshot.providers` と `BackendEvent::ProviderUsage.providers` に descriptor 一覧を載せ、旧 snapshot は `providers` なしで読める互換を保つ。n/a の表示文言は英語 `n/a`。
- 取得戦略の調査結果（FR-006、plan に記録）: Grok Build = LocalTokens（`updates.jsonl` の usage に token 数はあるが rate limit／reset／quota のフィールドは無い）／Antigravity CLI = CliOutput（`agy -p /usage --output-format json` が 5h／週次 bucket を返す。未インストールで未実測）／OpenCode = LocalTokens（`opencode.db` 等の tokens と cost。上限情報なし）／OpenClaw = CliOutput（`openclaw status --usage --json`）／Hermes Agent = CliOutput（`hermes usage --json`、provider 依存）／GitHub Copilot = Api（internal。`gh api copilot_internal/user` の quota_snapshots。非公開・未ドキュメントで安定性を満たさない）。
- 判定（PM default ruling、override 可）: v1 は上記 6 provider すべてを `UsageState::Unknown`（n/a）で列挙し、実取得へは昇格しない。CliOutput の 3 provider は使用率とリセット時刻を取れるが、定期ポーリングでサブプロセス起動と外部通信が発生し、Claude と同じく利用者の opt-in 設定が要るため、opt-in 設計を伴う別 slice の候補として記録するに留める。LocalTokens の 2 provider は FR-003 に従い n/a のまま、tooltip で上限不明を示す。判定基準は「公式または安定したローカル形式で、使用率またはリセット時刻を再現可能に取得できる」ものだけを実取得に昇格すること。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #7347（本文格納型 SPEC）から転記。原典 FR-001〜FR-007 と AC-1〜AC-7 をそのまま対応づけた。
- v2 r1（2026-12-08、#8149）: 原典（Issue #7347 の本文）と箇条単位で照合した。FR-001〜FR-007 と AC-001〜AC-007 は原典と同文。原典にあって本ファイルに無かった成功基準 3 項目を AC-008〜AC-010 として原文のまま追加した。差し替え 0 件、追加 3 件。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 3 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-002、FR-004、AC-001。文面は変えていない。
- v4 r1（2026-12-25、#7007）：意味変更。AC-010 の USAGE 表示と popover の置き場所を読み替えた。元の文面は変えていない。
