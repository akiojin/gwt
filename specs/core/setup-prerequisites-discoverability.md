---
id: setup-prerequisites-discoverability
title: "初回セットアップの前提条件が発見できない — 必要なツール（npm・Python等）と導入手順が製品内から分からない"
area: core
version: 1
revision: 2
status: current
depends_on:
  - clean-environment-bootstrap
issues:
  - 7022
supersedes_issues:
  - 7022
---

## 目的と対象範囲

### 問題（オーナー指摘）

gwt を動かすために必要なセットアップ手順が全く分からない。これはバグとして扱う（ドキュメント不足ではなく、製品側の発見可能性の欠陥）。

### 実機で踏んだ実例（2026-11-10、新規 Mac「ティアーズオブヘブン 7th」）

1. gwt 本体を入れて起動しても、PM は起動できない。対応エージェント CLI が1つも入っていないため。
2. Settings → Supported Agents の INSTALL ボタンにつまずくと、エラーメッセージとされる「Close all live agent panes and wait for pending agent launches before maintenance.」という文面が出るだけで、**何をすれば次に進めるのか分からない**。
3. Codex の導入には npm が要るが、npm（＝Node.js）が要ることは製品内のどこにも出てこない。Node.js 自体の入れ方も案内されない。
4. **Python も必要なはず**——実際にコード上、共有プロジェクトインデックスの runtime を bootstrap／repair する際に Python 3.10+ が要る（下記）。これも初回起動時に検出・案内されない。
5. Homebrew のような基盤ツールの要否も含め、「このマシンに何が揃っていれば gwt が動くのか」の全体像を提示する場所が製品内に存在しない。

結果として、セットアップの知識がない利用者は、エラーの文面だけを手がかりに外部情報を探し回ることになる。

### 前提条件の棚卸し（コード・README 実査、origin/develop 時点）

README の Requirements 節に散在している事実は以下。ただし README を読まなければ分からず、製品内（初回起動・Settings・エラー表示）からは到達できない。

| 前提 | 根拠 | 製品内での提示 |
|---|---|---|
| `git` が PATH にある | README Requirements | なし |
| `gh auth login` 済み（GitHub 連携機能） | README Requirements | なし |
| エージェント CLI が PATH にある（claude / codex / grok / agy 等） | README Requirements、#7020 の裁定＝初回セットアップの前提 | Settings の一覧で状態は見えるが、前提であることの説明なし |
| **Python 3.10+**（プロジェクトインデックス runtime の bootstrap／repair 時） | README Requirements、`crates/gwt-core/src/runtime.rs`（python3.13〜3.10 と `python3` を探索し venv を構築） | なし。必要になった瞬間に初めて失敗として現れる |
| **Node.js / npm**（npm 経由で配布されるエージェント CLI の install／update、hooks の一部） | Supported Agents の配布メタデータ（Codex・Grok・OpenCode・OpenClaw は npm）。`crates/gwt-skills/src/provider_hooks.rs` は `node` を実行する | なし。npm 不在時の失敗理由も案内されない |
| AI プロバイダの資格情報（サブスクリプションログイン、または ANTHROPIC_API_KEY 等） | README Requirements | エージェント初回起動時のウィザード任せ |
| Homebrew 等のパッケージ管理基盤 | 上記ツールの実際の導入経路（macOS では .pkg 公式インストーラか Homebrew が現実解） | なし。要否の判断材料自体がない |

### 担当について

新規の導線・表示に触れるため Mac レーン側の領分に近い。着手前に Mac 側 PM と調整すること。VM レーンは二重着手回避のため着手しない。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

### 求めること（対処案）

- **A. 前提条件チェックの可視化**：初回起動時と Settings に「セットアップ状況」として、上表の各前提を 検出済み／未検出 で一覧表示する。検出は既存の PATH 探索（runtime.rs の Python 探索、エージェント検出）を再利用できるはず。
- **B. 未達項目ごとの導入手順の提示**：未検出の項目には、その場で導入方法（公式インストーラへのリンク、実行すべきコマンド、Homebrew 経由の選択肢）を具体的に出す。「Install the agent manually and relaunch」のような抽象的な指示で終わらせない。
- **C. エラーメッセージの改善**：少なくとも前提未達が原因の失敗では、原因と次の一手を文面に含める。#7020 で切り分けた「前提未達を BLOCK や Critical 通知で積み上げず、一度だけ静かに示す」方針と整合させる。
- **D. README／ドキュメントとの一致**：製品内の提示内容と README の Requirements を単一の前提リストとして揃え、どちらか一方だけが更新されて乖離しないようにする。

## 受け入れ基準

1. クリーンな Mac（git とブラウザのみ）で gwt を初回起動すると、不足している前提が一覧で分かり、各項目の導入手順にその場から到達できる。
2. npm 未導入の状態で Codex の INSTALL を試みると、「npm（Node.js）が必要であること」と導入手順が表示され、汎用的な失敗文面だけで終わらない。
3. Python 未導入の状態では、インデックス runtime が必要になる前に（または必要になった時点で）Python 3.10+ が必要な旨と導入手順が表示される。
4. 前提が全て揃った状態では、セットアップ不足に関する表示は出ない（ノイズにならない）。

## 非機能要件

なし

## 依存仕様

- clean-environment-bootstrap（Issue #7020）：本仕様は #7020 の「前提の明記」残課題を、オーナー指摘を受けて独立した Issue として具体化したもの。#7020 の裁定：初回セットアップは「対応エージェントがインストール済み」を前提としてよい——だからこそ、その前提と残りの前提一式を利用者が発見できることが必要になる。
- #7007（GUI のタスク中心再設計。セットアップ状況の置き場所は Home の設計と関わる）

## 変更履歴

- v1 r1（2026-12-03）：Issue #7022 から移行（初版）
