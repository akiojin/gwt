---
id: custom-agents-removal
title: "Custom Agents 機能を廃止する — Hermes / OpenClaw / OpenCode 等が組み込みエージェントになり不要"
area: core
version: 1
revision: 4
status: current
depends_on: []
issues:
  - 7026
supersedes_issues:
  - 7026
---

## 目的と対象範囲

### Summary

オーナー判断により Custom Agents（任意 CLI コマンドをエージェントとして登録する機能）を廃止する。Hermes・OpenClaw・OpenCode など、従来カスタムで使っていた CLI は組み込みエージェントとして対応済みであり、カスタム経路を残す必要が無い。

### User request (2026-11-10)

> Custom Agentsの項目ですが、HermesやOpenClew、OpenCodeなどがありますので廃止にしたい。

### Background

- Custom Agents の導入元: SPEC Issue #1921（CLOSED）。
- README / README.ja は「その他の CLI コマンドはカスタムエージェントとして引き続き利用できます」「（Gemini 撤去後も）カスタムエージェントによる独自コマンドの利用は引き続き可能」と記載しており、記述の撤去が必要。
- `crates/` 配下で 58 ファイルが custom agent を参照（設定 UI、Launch Wizard、Issue Monitor 起動プロファイル、検出、永続化、テスト）。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

### Scope (要設計)

- **FR-001**: Settings の Custom Agents 項目、Launch Wizard / Monitor 起動プロファイル / PM 起動プロファイルからカスタムエージェントの選択・追加経路を撤去する。
- **FR-002**: 保存済みのカスタムエージェント設定と、それを参照する起動プロファイル・保存済みセッションは、Gemini 撤去（Issue #4660）と同様に「対象を名指しする警告を出して無視し、元ファイルは変更しない」移行とする。起動プロファイルがカスタムのみの場合は、Monitor が原因を名指しして起動不可を示す。
- **FR-003**: README / README.ja / 関連 SPEC の記述を更新する。
- **FR-004**: 不要になったコード・テストを削除する。

## 受け入れ基準

- AC-1: Settings・Launch Wizard・Monitor/PM 起動プロファイルのどこからもカスタムエージェントを追加・選択できないことを検証する。
- AC-2: カスタムエージェント設定が保存済みの環境で起動すると、対象名を含む警告が 1 回表示され、設定ファイルが変更されないことを検証する。
- AC-3: カスタムエージェントを指す既存の起動プロファイル・保存済みセッションが、クラッシュせず名指しの警告とともに無視されることを検証する。
- AC-4: 組み込みエージェント（Claude Code / Codex / Hermes / OpenClaw / OpenCode / Grok / Antigravity / Copilot）の検出・起動に回帰が無いことを検証する。
- AC-5: README / README.ja からカスタムエージェントの記述が除かれていることを確認する。

## 非機能要件

なし

## 依存仕様

関連として本文で挙げられているもの：

- SPEC Issue #1921（エージェント管理 — カスタムエージェント導入元）
- Issue #4660（Gemini 撤去時の移行パターン）
- Issue #7025（Hermes の接続先 LLM 切替）

## 変更履歴

- v1 r4（2026-12-08、#8149）：機能要件の節の番号つきの箇条に FR-001〜FR-004 を付番した（元は ID なし。文面は変えていない）。
- v1 r1（2026-12-03）：Issue #7026 から移行（初版）
