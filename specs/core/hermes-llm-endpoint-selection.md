---
id: hermes-llm-endpoint-selection
title: "Hermes の接続先 LLM（Z.ai GLM / ローカル LLM 等）をエージェント設定と Monitor 起動プロファイルで選択・切替できるようにする"
area: core
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 7025
supersedes_issues:
  - 7025
---

## 目的と対象範囲

### Summary

Hermes Agent は接続する LLM（Provider / Model）によって性質が変わる。現状 Provider / Model を選べるのは手動 Launch Wizard だけで（Issue #3152 / Issue #3863）、エージェント設定・Issue Monitor 起動プロファイル（`IssueMonitorLaunchProfile`）・PM 起動プロファイルには Hermes の Provider 指定が無い。そのため Monitor の自動起動で「Hermes + Z.ai GLM」「Hermes + ローカル LLM」などを使い分けられない。また Provider 定義（接続先エンドポイント・API キー・モデル）を gwt から設定する導線も無い。

### User request (2026-11-10)

> Hermesの場合、接続するLLMによって変わります。今はエージェントの設定がないのでできないのですが、HermesでZ.aiのGLMだったり、ローカルLLMだったり切り替えれますので、その設定もできるようにする必要があります。

### Background

- `crates/gwt/src/issue_monitor.rs` `IssueMonitorLaunchProfile` は agent_id / model / reasoning / version / session_mode / skip_permissions / fast_mode / runtime_target 等のみで `hermes_provider` を持たない。
- `hermes_provider` は `crates/gwt/src/launch_wizard/*` と `crates/gwt-skills/src/provider_hooks.rs`（`~/.hermes/config.yaml` 実読み）にのみ存在。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

### Scope (要設計)

- **FR-001**: Monitor / PM 起動プロファイルとエージェント設定に Hermes の Provider（＋その Provider に属する Model）を持たせ、同じ `agent_id: hermes` でも Provider 違いを別候補としてプールに並べられるようにする。（2026-12-25 のオーナー決定で置き換え：つなぎ先は Hermes だけの設定ではなく、全ツール共通の実行環境の行になり、モデルは課題の熟練度で決まる。既定のモデルも、つなぎ先とモデルの組の候補も持たない。後継は specs/core/runtime-environment-model.md の FR-026〜FR-030。削除せず明記して残す）
- **FR-002**: 設定 UI で Hermes の Provider 定義（例: Z.ai GLM、OpenAI 互換のローカル LLM エンドポイント）を参照・追加・編集できるようにする。`~/.hermes/config.yaml` を直接書くか、Hermes の公式設定経路を使うかは設計で決める。秘密情報（API キー）の保存先と表示を明示する。（差異注記：「`~/.hermes/config.yaml` を直接書くか、Hermes の公式設定経路を使うかは設計で決める」は、Issue #7025 のコメント 6771713301「設計方針（オーナー承認、2026-11-10）」で「`~/.hermes/config.yaml` は書き換えない（候補として読むだけ）」に決着した。FR-004 を参照）
- **FR-003**: 起動時に選択 Provider が config に無い／到達不可の場合の検出とエラー表示。

### 設計方針（オーナー承認、2026-11-10）が定める要件

出典はIssue #7025 のコメント 6771713301「設計方針（オーナー承認、2026-11-10）」。原典は ID を持たないため、続きの番号を付番した（文面は原典のまま）。

- **FR-004**: 接続先の定義は gwt 側で管理し、起動時に Hermes へ渡す。`~/.hermes/config.yaml` は書き換えない（候補として読むだけ）。
- **FR-005**: Agent Settings > Hermes の「接続先」一覧: gwt が管理する接続先と、`~/.hermes/config.yaml` から読んだ接続先（読み取り専用の表示）を並べる。（置き換え、2026-12-26 に明記：Hermes だけのつなぎ先の一覧は置かない。手元のモデルとほかの会社のキーは、全部のツールに共通のアカウントの 1 列に並ぶ。後継は specs/core/tools-and-accounts.md の FR-016・FR-020・FR-025。削除せず明記して残す）
- **FR-006**: 接続先の追加・編集: 種別（Z.ai GLM／OpenAI 互換ローカル LLM（Ollama・LM Studio・vLLM 等）／その他）、Base URL、API キー、既定モデル、表示名。（2026-12-25 のオーナー決定で置き換え：既定モデルの欄だけを無くす。種別、接続先の URL、キー、表示名は残る。削除せず明記して残す）
- **FR-007**: API キーは OS のキーチェーン（macOS Keychain／Windows Credential Manager）に保存し、gwt の設定ファイル・UI・ログ・Board に平文で出さない。
- **FR-008**: 「接続テスト」ボタン: エンドポイント到達性とモデル一覧の取得を確認する。
- **FR-009**: 既定の接続先とモデルを選べる（Issue #7030 の Codex / Claude 設定と同じ画面・同じ保存形式）。（2026-12-25 のオーナー決定で置き換え：つなぎ先は Hermes だけの設定ではなく、全ツール共通の実行環境の行になり、モデルは課題の熟練度で決まる。既定のモデルも、つなぎ先とモデルの組の候補も持たない。後継は specs/core/runtime-environment-model.md の FR-026〜FR-030。削除せず明記して残す）
- **FR-010**: Launch Wizard と Issue Monitor / PM 起動プロファイルで「Hermes + 接続先 + モデル」を 1 候補として選べ、同じ hermes でも接続先違いを別候補として並べられる（`prefer_for` で作業種別ごとに使い分け可能）。（#4777 AC-085、2026-12-24 改訂：`prefer_for` は廃止し、作業種別による使い分けは行わない。）（2026-12-25 のオーナー決定で置き換え：つなぎ先は Hermes だけの設定ではなく、全ツール共通の実行環境の行になり、モデルは課題の熟練度で決まる。既定のモデルも、つなぎ先とモデルの組の候補も持たない。後継は specs/core/runtime-environment-model.md の FR-026〜FR-030。削除せず明記して残す）
- **FR-011**: 起動時に接続先を Hermes の CLI 引数または環境変数で渡す。実装前に、Hermes が起動時の provider / base URL / API キー指定に対応しているかを公式情報で確認し、本 Issue に出典を記録すること。対応していない場合は、Hermes の設定を一時ファイルで重ねる方法を検討し、ユーザーの config.yaml は変更しない。
- **FR-012**: 起動前に接続先へ疎通確認し、到達できなければその候補を理由を名指しして見送り、他候補の起動を妨げない。

### 表示名の方針（オーナー指摘、2026-11-10）が定める要件

出典はIssue #7025 のコメント 6771725488「表示名の方針（オーナー指摘、2026-11-10）」。原典は ID を持たないため、続きの番号を付番した（文面は原典のまま）。

- **FR-013**: 「Hermes」だけでは、どの LLM で動くかが分からない。Hermes は常に Hermes ＋ 接続先 ＋ モデルの組で表示する。表示形式: `Hermes · <接続先の表示名> · <モデル>`。例: `Hermes · Z.ai GLM · glm-4.6`、`Hermes · ローカル (Ollama) · qwen3-coder`（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）
- **FR-014**: 接続先の種類をバッジで示す: クラウド（API キー課金）／ローカル（自機・無課金）。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）
- **FR-015**: 適用箇所: Agent Settings の一覧と候補プール、Launch Wizard のエージェント選択、Issue Monitor の起動プロファイル・roster メンバー、エージェント窓のタイトル、Board の agent card、`issue.monitor.status` の agent 表示。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）
- **FR-016**: 接続先が未設定の Hermes は `Hermes · 接続先未設定` と表示し、起動候補にしない。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）

## 受け入れ基準

- AC-1: Issue Monitor の起動プロファイルに `agent_id: hermes` と Provider/Model の組を複数登録でき、Monitor の自動起動がその Provider/Model で Hermes を起動することを検証する。（2026-12-25 のオーナー決定で置き換え：つなぎ先は Hermes だけの設定ではなく、全ツール共通の実行環境の行になり、モデルは課題の熟練度で決まる。既定のモデルも、つなぎ先とモデルの組の候補も持たない。後継は specs/core/runtime-environment-model.md の FR-026〜FR-030。削除せず明記して残す）
- AC-2: エージェント設定（GUI）で Hermes の Provider/Model を選択でき、`~/.hermes/config.yaml` 由来の候補と自由入力フォールバックがあることを検証する。（2026-12-25 のオーナー決定で置き換え：モデルを人が選ぶ画面は置かない。後継は specs/core/runtime-environment-model.md の FR-030。削除せず明記して残す）
- AC-3: Z.ai GLM とローカル LLM（OpenAI 互換エンドポイント）の Provider 定義を gwt から追加・切替でき、API キーが平文で UI/ログに出ないことを検証する。
- AC-4: 存在しない Provider を指定した起動が、原因を名指しするエラーで失敗し、他プロファイルの起動を妨げないことを検証する。

追加の受け入れ基準（出典：Issue #7025 のコメント 6771713301「設計方針（オーナー承認、2026-11-10）」の「追加 AC」）：

- AC-5: Hermes が起動時の接続先指定をどの方法で受け付けるか、公式情報の出典付きで記録する。
- AC-6: gwt で接続先を追加・編集・削除しても `~/.hermes/config.yaml` が変更されないことを検証する。
- AC-7: API キーが OS キーチェーンに保存され、gwt の設定ファイル・ログ・UI に平文で現れないことを検証する。
- AC-8: 接続テストが成功・失敗の両方で理由を表示することを検証する。

追加の受け入れ基準（出典：Issue #7025 のコメント 6771725488「表示名の方針（オーナー指摘、2026-11-10）」の「追加 AC」）：

- AC-9: 上記の全表示箇所で、Hermes が接続先とモデルを含む名前で表示されることを検証する。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）
- AC-10: 同じ Hermes で接続先違いの候補が、一覧上で区別できることを検証する。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）
- AC-11: 接続先未設定の Hermes が『接続先未設定』と表示され、Monitor の起動候補から除外されることを検証する。（置き換え、2026-12-26 に明記：「Hermes · つなぎ先 · モデル」の 1 つの名前にはしない。タスクの会話に、ツール、モデル、使っているアカウントを別々に出す。使えるアカウントが無いツールは、始められない理由を出す。後継は specs/core/tools-and-accounts.md の FR-025 と specs/gui/launch-wizard.md の FR-189。削除せず明記して残す）

原典のチェック欄は持ち越さない（原典では AC-1〜AC-11 の全件が未チェック）。AC-9 の「上記の全表示箇所」は、同じコメントの「適用箇所」（FR-015）を指す。

## 非機能要件

なし

## 依存仕様

関連として本文で挙げられているもの：

- Issue #3152（Hermes エージェント整合）
- Issue #3863（Hermes の Model / Profile / Toolsets / Skills 選択式化）
- Issue #3914（Monitor 起動プロファイルの prefer_for）

## 設計

Issue #7025 のコメント 6771713301「設計方針（オーナー承認、2026-11-10）」の要点（原文）：

- 接続先の定義は gwt 側で管理し、起動時に Hermes へ渡す。`~/.hermes/config.yaml` は書き換えない（候補として読むだけ）。
- API キーは OS のキーチェーン（macOS Keychain／Windows Credential Manager）に保存し、gwt の設定ファイル・UI・ログ・Board に平文で出さない。
- 既定の接続先とモデルを選べる（Issue #7030 の Codex / Claude 設定と同じ画面・同じ保存形式）。
- 起動時に接続先を Hermes の CLI 引数または環境変数で渡す。対応していない場合は、Hermes の設定を一時ファイルで重ねる方法を検討し、ユーザーの config.yaml は変更しない。
- 起動前に接続先へ疎通確認し、到達できなければその候補を理由を名指しして見送り、他候補の起動を妨げない。

Issue #7025 のコメント 6771725488「表示名の方針（オーナー指摘、2026-11-10）」の要点（原文）：

- Hermes は常に Hermes ＋ 接続先 ＋ モデルの組で表示する。表示形式: `Hermes · <接続先の表示名> · <モデル>`。
- 接続先が未設定の Hermes は `Hermes · 接続先未設定` と表示し、起動候補にしない。

関連（Issue #7025 のコメント 6771684296、2026-11-10）：本 Issue の Hermes Provider / Model 設定は同じ設定画面・同じ保存形式に載るよう設計を揃えること（Issue #7030 と bundle）。

## 変更履歴

- v3 r1（2026-12-25、#9052）：意味変更。つなぎ先を全ツール共通の実行環境に移し、モデルを人が選ばないオーナー決定を反映した。接続先の保存（FR-004・FR-006）、キーの置き場（FR-007）、接続テスト（FR-008）、起動時の渡し方（FR-011・FR-012）は、全ツール共通の要件としてそのまま生きる。
- v1 r4（2026-12-08、#8149）：機能要件の節の番号つきの箇条に FR-001〜FR-003 を付番した（元は ID なし。文面は変えていない）。
- v1 r1（2026-12-03）：Issue #7025 から移行（初版）
- v1 r5（2026-12-08、#8149）：転記漏れを補った。Issue #7025 のコメント 6771713301「設計方針（オーナー承認、2026-11-10）」とコメント 6771725488「表示名の方針（オーナー指摘、2026-11-10）」から、機能要件 FR-004〜FR-016（続きの番号を付番）、受け入れ基準 AC-5〜AC-11、設計の節を足した。FR-002 に、「設計で決める」が「`~/.hermes/config.yaml` は書き換えない」に決着したことを差異注記として添えた。FR-001〜FR-003 と AC-1〜AC-4 の文面は変えていない。
- v2 r1（2026-12-24、#4777）意味変更。`prefer_for` による作業種別ごとの使い分けを廃止した（FR-010）。
- v4 r1（2026-12-26、#8149）：意味変更。つなぎ先の一覧と名前の出し方の置き換えを明記した。文面は変えていない。
