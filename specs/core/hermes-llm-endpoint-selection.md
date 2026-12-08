---
id: hermes-llm-endpoint-selection
title: "Hermes の接続先 LLM（Z.ai GLM / ローカル LLM 等）をエージェント設定と Monitor 起動プロファイルで選択・切替できるようにする"
area: core
version: 1
revision: 4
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

- **FR-001**: Monitor / PM 起動プロファイルとエージェント設定に Hermes の Provider（＋その Provider に属する Model）を持たせ、同じ `agent_id: hermes` でも Provider 違いを別候補としてプールに並べられるようにする。
- **FR-002**: 設定 UI で Hermes の Provider 定義（例: Z.ai GLM、OpenAI 互換のローカル LLM エンドポイント）を参照・追加・編集できるようにする。`~/.hermes/config.yaml` を直接書くか、Hermes の公式設定経路を使うかは設計で決める。秘密情報（API キー）の保存先と表示を明示する。
- **FR-003**: 起動時に選択 Provider が config に無い／到達不可の場合の検出とエラー表示。

## 受け入れ基準

- AC-1: Issue Monitor の起動プロファイルに `agent_id: hermes` と Provider/Model の組を複数登録でき、Monitor の自動起動がその Provider/Model で Hermes を起動することを検証する。
- AC-2: エージェント設定（GUI）で Hermes の Provider/Model を選択でき、`~/.hermes/config.yaml` 由来の候補と自由入力フォールバックがあることを検証する。
- AC-3: Z.ai GLM とローカル LLM（OpenAI 互換エンドポイント）の Provider 定義を gwt から追加・切替でき、API キーが平文で UI/ログに出ないことを検証する。
- AC-4: 存在しない Provider を指定した起動が、原因を名指しするエラーで失敗し、他プロファイルの起動を妨げないことを検証する。

## 非機能要件

なし

## 依存仕様

関連として本文で挙げられているもの：

- Issue #3152（Hermes エージェント整合）
- Issue #3863（Hermes の Model / Profile / Toolsets / Skills 選択式化）
- Issue #3914（Monitor 起動プロファイルの prefer_for）

## 変更履歴

- v1 r4（2026-12-08、#8149）：機能要件の節の番号つきの箇条に FR-001〜FR-003 を付番した（元は ID なし。文面は変えていない）。
- v1 r1（2026-12-03）：Issue #7025 から移行（初版）
