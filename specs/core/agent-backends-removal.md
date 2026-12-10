---
id: agent-backends-removal
title: "Agent Backends（Backend Override）を廃止する — 全層実装済みだが JS 送信と起動側の消費が無く dead-end のため製品から撤去する"
area: core
version: 1
revision: 4
status: current
depends_on: []
issues:
  - 7505
supersedes_issues:
  - 7505
---

## 目的と対象範囲

### Summary

オーナー判断（2026-11-12）により、Custom Agents とあわせて **Agent Backends（Backend Override）を廃止する**。本 Issue はそのうち **Agent Backends 側の製品撤去**を扱う。

Custom Agents 側の撤去は Issue #7026 が既にカバーしている（Settings の Custom Agents 項目、Launch Wizard／Monitor／PM 起動プロファイルからの選択・追加経路、保存済み設定の移行、README 記述、コード削除、AC-1〜AC-5）。本 Issue は #7026 と重複しないよう、**Agent Backends 固有の範囲のみ**を対象とする。両者は同じ Settings 面と `~/.gwt/config.toml` を触るため、実装時は相互に調整すること。

なお対話型モック（Issue #7007）からの Custom Agents／Backends の除去は完了済み。本 Issue は製品側（UI・WS・config・起動経路）の撤去である。

### Background — dead-end 連鎖の確定（Agents 深掘り調査）

根拠は Agents 領域の深掘り調査（問題 A-1〜A-8）。Agent Backends は「完成させるための配線が欠けたまま止まった機能」であり、現行製品では GUI 経路が存在しない dead-end になっている：

- **変更系が全層実装済みなのに JS 送信だけが無い**（A-1）：プロファイル型・検証（`crates/gwt-agent/src/backend.rs`）、永続化（`backend_store.rs`、config の `[builtinAgents.<agent>.backends.<id>]`）、サービス（`crates/gwt/src/backend_service.rs`）、WS dispatch（`agent_backend_dispatch.rs`、5 kind）、プロトコル（Req 5件＋Event 4件、`protocol.rs`）、サーバー受付・Hub 許可リスト、JS 受信処理まで実装済みだが、JS の送信は `list_agent_backends` のみ。Settings の Backends タブは行表示だけの read-only mirror でボタン類が一切無い。
- **起動時に一切効かない**（A-2）：`AgentLaunchBuilder.backend_profile` の env 注入（Claude Code 向け `ANTHROPIC_BASE_URL` 等、Codex 向け CODEX_HOME 生成）は実装済みだが、本番の呼び出しはゼロ（呼び出しはテスト内のみ）。`build_launch_config` は backend を扱わず、`[builtinAgents]` を起動経路で読むコードも無い。セッションの `backend_id`（FR-102）も本番で値が入る経路が無い。**config.toml を手編集しても起動に反映されない。**
- **案内が存在しない導線を指す**（A-3、dead-end 連鎖）：
  - レガシー行で起動しようとすると Wizard が「Settings → Agent Backends で再登録せよ」と案内して拒否するが、そのタブでは登録できない（`launch_request.rs` の拒否メッセージ）。
  - Custom Agents タブの追加ボタンは「＋ Add Claude Code backend (moved to Agent Backends)」という誘導に置換され、誘導先で追加できない。
  - service 層の検証エラーも「Agent Backends Settings tab を使え」と案内するが、同タブでは登録できない。
  - 結果として、LLM リダイレクト（LM Studio／llmlb／自己ホスト gateway 等へ向ける）を行う GUI 経路は現行製品に存在しない。
- **統治 SPEC との不整合**（A-6／A-7／A-8）：SPEC-1921 は CLOSED で tasks は全て完了扱いだが、FR-099 のフォーム群・「Default <Provider>」行、FR-100 の Wizard Backend 選択ステップは未実装のまま、未完分を追う OPEN Issue が存在しなかった。JS コメントは mirror を「FR-101 silent migration が作った行の確認」と説明するが、FR-101 は #4825 で廃止済みで移行は本番結線されなかったため、説明自体が実態と食い違う。

つまり選択肢は「FR-099／100 を今から完成させる」か「撤去する」かの二択であり、オーナー判断は**撤去**である。将来 LLM 接続先の切替が必要になった場合は、Issue #7278（Agent／Tool 分離：Tool インスタンスのプール管理）の設計の中で改めて扱い、本 dead code を土台にしない。

## 対象外

対象外として明記された事項はない。なお Summary のとおり、Custom Agents 側の撤去は Issue #7026 が扱い、本仕様は Agent Backends 固有の範囲のみを対象とする。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

### 移行・互換の注意

- `~/.gwt/config.toml` に `[builtinAgents.<agent>.backends.<id>]` が残っている環境では、#4660（Gemini 撤去）／#7026 と同じパターンで扱う：**対象を名指しする警告を出して無視し、設定ファイル自体は変更しない**。
- `backend_id` を持つ保存済みセッションは、クラッシュせず、backend を無視して（既定の接続先で）再開できること。無視した旨が分かること。
- 組み込みエージェント（Claude Code／Codex／Grok Build／Antigravity／OpenCode／OpenClaw／Hermes／Copilot）の検出・起動、Supported Agents（Tool の検出・保守）面、roster（AgentMember）には影響を与えないこと。これらは Backends とは別の健全な配線であり、本 Issue の撤去対象ではない。
- Issue #6943（React 移行）との関係：Settings 面は React へ段階移行中であり、**React 側に Agent Backends 面を再実装しない**こと。本 Issue に `gwt-hold` を付けるのは #7026 と同様、実装タイミングを #7007／#6943 の Settings 面の扱いと揃えるためであり、Issue 化自体は先行して行う。

## 機能要件

### Scope（Agent Backends 固有の撤去範囲）

- **FR-001**: **Settings UI**：Agent Backends セクション／タブ（`settings-surface.js` の `renderAgentBackendsList` 等、list の送信・受信処理を含む）を撤去する。Custom Agents タブ側の「(moved to Agent Backends)」誘導ボタンは、誘導先の消滅に合わせて本 Issue で除去する（#7026 の Custom Agents 撤去と実装が重なる場合はどちらか一方で実施し、二重作業しない）。
- **FR-002**: **WS／プロトコル**：Agent Backends の Req 5件＋Event 4件（list／add／update／delete／test および saved／deleted／error 等）を `protocol.rs` から撤去し、`agent_backend_dispatch.rs`、app_runtime の dispatch arm、Hub 許可リストの該当エントリを削除する。
- **FR-003**: **サービス／永続化層**：`backend_service.rs`、`backend_store.rs`、`gwt-agent` の `backend.rs`（`AgentBackendProfile` と検証）を削除する。あわせて接続テスト（probe、`TestAgentBackendConnection`）の未配線コードも削除する。
- **FR-004**: **起動経路**：`AgentLaunchBuilder.backend_profile` と env 注入コード（Claude Code 向け env 注入、Codex 向け CODEX_HOME 生成のうち Backend 専用の部分。他の用途があるものは残すこと）、セッションの `backend_id` の解決処理を撤去する。Launch Wizard のレガシー行拒否メッセージは、存在しないタブへ案内しない文面へ改める（または #7026 の移行警告に統合する）。
- **FR-005**: **ドキュメント／コメント**：SPEC-1921 の FR-099〜FR-103 が現行機能であるかのような記述・JS コメント（FR-101 migration mirror の説明を含む）を、廃止済みであることが分かる形に整理する。README 等に Backend Override の記述があれば除去する。

## 受け入れ基準

- AC-1: Settings のどこにも Agent Backends のセクション／タブが表示されず、他の面（Custom Agents 誘導ボタンを含む）から存在しないタブへの案内が残っていないことを検証する。
- AC-2: Agent Backends の WS kind（Req／Event）がプロトコル・dispatch・Hub 許可リストから除去され、旧クライアント相当のリクエストでもエラー応答で処理されクラッシュしないことを検証する。
- AC-3: `[builtinAgents.*.backends.*]` が保存済みの config.toml で起動すると、対象を名指しする警告が表示され、設定ファイルが変更されず、組み込みエージェントが既定の接続先で起動できることを検証する。
- AC-4: `backend_id` を持つ保存済みセッションが、クラッシュせず backend を無視して再開できることを検証する。
- AC-5: 組み込みエージェントの検出・起動、Supported Agents の Install／Update、roster の操作に回帰が無いことを検証する。
- AC-6: コードベースとドキュメントに、Agent Backends が現行機能であるかのような記述（FR-101 migration mirror の説明コメントを含む）が残っていないことを確認する。

## 非機能要件

なし

## 依存仕様

関連として本文で挙げられているもの：

- Issue #7026（Custom Agents 機能の廃止 — 本 Issue と対をなす撤去。Settings 面と config の移行警告は共通パターン）
- Issue #6943（GUI の描画層を React に移す — Settings 面を React で再実装しないための連携先）
- Issue #7007（GUI タスク中心再設計 — モックからの除去は完了済み）
- Issue #7278（Agent／Tool 分離 — 将来の接続先管理が必要な場合の受け皿）
- SPEC Issue #1921（エージェント管理 — Backend Override の導入元、FR-099〜FR-103）
- Issue #4825（FR-101 migration の廃止を定めた改正）
- Issue #4660（Gemini 撤去時の移行パターン）

## 変更履歴

- v1 r4（2026-12-08、#8149）：機能要件の節の番号つきの箇条に FR-001〜FR-005 を付番した（元は ID なし。文面は変えていない）。
- v1 r1（2026-12-03）：Issue #7505 から移行（初版）
